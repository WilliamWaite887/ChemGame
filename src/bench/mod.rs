//! Shared physical apparatus. Controls are leased individually, never as a whole table.
use crate::{
    chem_data::ChemDb,
    containers::{Container, ContainerKind, HeldBy, InventorySlot, LoadedBy},
    interaction::InteractionMode,
    machines::{Machine, MachineKind, ReactionsFired},
    player::Chemist,
    AppState,
};
use bevy::ecs::entity::MapEntities;
use bevy::ecs::message::MessageCursor;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Kelvin, MeteredFlow, Units};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod layout;
mod piping;
mod presentation;
#[cfg(test)]
mod preview;
#[cfg(test)]
mod tests;
pub(crate) mod ui;

pub const CATALOG_RON: &str = include_str!("../../assets/data/lab.bench.ron");
#[derive(Resource, Deserialize, Clone)]
pub struct BenchCatalog {
    pub gravity_rate: f32,
    pub pump_rate: f32,
    pub thermal_response: f32,
    pub ambient_response: f32,
    pub heating_range: (f32, f32),
    pub cooling_range: (f32, f32),
    pub module_prices: [u32; 4],
}
impl Default for BenchCatalog {
    fn default() -> Self {
        ron::from_str(CATALOG_RON).expect("valid bench catalogue")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BenchModuleKind {
    HeatPlate,
    DosingPump,
    CoolingCoil,
    DualFeed,
}
impl BenchModuleKind {
    pub const ALL: [Self; 4] = [
        Self::HeatPlate,
        Self::DosingPump,
        Self::CoolingCoil,
        Self::DualFeed,
    ];
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|x| *x == self).unwrap()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::HeatPlate => "Bench heat plate",
            Self::DosingPump => "Bench dosing pump",
            Self::CoolingCoil => "Bench cooling coil",
            Self::DualFeed => "Bench dual-feed controller",
        }
    }
}
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BenchModuleKit(pub BenchModuleKind);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BenchSocket {
    FeedA,
    FeedB,
    Reaction,
    Collection,
}
impl BenchSocket {
    pub const ALL: [Self; 4] = [Self::FeedA, Self::FeedB, Self::Reaction, Self::Collection];
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap()
    }
    /// Offsets from the machine root (the root is at tabletop half-height).
    pub fn offset(self) -> Vec3 {
        match self {
            Self::FeedA => Vec3::new(-0.92, 0.93, -0.03),
            Self::FeedB => Vec3::new(-0.40, 0.93, -0.03),
            Self::Reaction => Vec3::new(0.23, 0.58, 0.0),
            Self::Collection => Vec3::new(0.94, 0.48, 0.0),
        }
    }
    pub fn vessel_offset(self, kind: ContainerKind) -> Vec3 {
        self.offset() + Vec3::Y * (kind.dimensions().1 * 0.5)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::FeedA => "Feed A",
            Self::FeedB => "Feed B",
            Self::Reaction => "Reaction",
            Self::Collection => "Collection",
        }
    }
}
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize, MapEntities)]
pub struct InBench {
    #[entities]
    pub bench: Entity,
    pub socket: BenchSocket,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchAgitation(pub chem_sim::ReactionActivation);

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchState {
    pub modules: [bool; 4],
    pub feeds: [MeteredFlow; 2],
    #[serde(default)]
    pub collection: MeteredFlow,
    pub temperature: f32,
    pub powered: bool,
    /// The final revision slot is retained for saves made before instant agitation was removed.
    pub revisions: [u64; 11],
    /// Actual transferred volume in the latest quantum, used for physical streams.
    pub flowing: [Units; 3],
    pub flow_colors: [[f32; 3]; 3],
    #[serde(default)]
    pub clock: f32,
}
impl Default for BenchState {
    fn default() -> Self {
        Self {
            modules: [false; 4],
            feeds: std::array::from_fn(|_| MeteredFlow::default()),
            collection: MeteredFlow {
                rate: 4.0,
                ..Default::default()
            },
            temperature: Kelvin::AMBIENT.0,
            powered: false,
            revisions: [0; 11],
            flowing: [Units::ZERO; 3],
            flow_colors: [[0.5; 3]; 3],
            clock: 0.0,
        }
    }
}
impl BenchState {
    pub fn has(&self, module: BenchModuleKind) -> bool {
        self.modules[module.index()]
    }
}

#[derive(Default, Component)]
struct Access {
    leases: HashMap<u8, (Entity, f64)>,
    nonces: HashMap<Entity, u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BenchAction {
    /// Mount a removable vessel, or pour into the fixed reaction vessel.
    Load {
        socket: BenchSocket,
        from: Option<crate::containers::CarrySlot>,
    },
    Eject(BenchSocket),
    Feed {
        index: u8,
        running: bool,
        rate: f32,
        target: Option<Units>,
    },
    Thermal {
        target: f32,
        powered: bool,
    },
    Buffer {
        acidic: bool,
    },
    Collect(Units),
    Install,
}
impl BenchAction {
    pub fn control(&self) -> usize {
        match self {
            Self::Load { socket, .. } | Self::Eject(socket) => socket.index(),
            Self::Feed { index, .. } => 4 + (*index as usize).min(1),
            Self::Thermal { .. } => 6,
            Self::Buffer { .. } => 7,
            Self::Collect(_) => 8,
            Self::Install => 9,
        }
    }
}
#[derive(Message, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub struct BenchCommand {
    #[entities]
    pub bench: Entity,
    pub nonce: u64,
    pub revision: u64,
    pub action: BenchAction,
}

/// The enclosed mixer uses the identical measured-transfer primitive at greater capacity.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixerFeed {
    pub flow: MeteredFlow,
    pub clock: f32,
}
#[derive(Message, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub struct MixerFeedRequested {
    #[entities]
    pub machine: Entity,
    pub rate: f32,
    pub amount: Units,
    pub running: bool,
}

/// Physics owned by the metered pass this frame. The ordinary machine pass
/// must not spend its chemistry or cooling budget a second time.
#[derive(Resource, Default)]
pub(crate) struct MeteredPass {
    pub containers: std::collections::HashSet<Entity>,
    pub buffers: std::collections::HashSet<Entity>,
}

pub struct BenchPlugin;
impl Plugin for BenchPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BenchCatalog>()
            .add_mapped_client_message::<BenchCommand>(Channel::Ordered)
            .add_mapped_client_message::<MixerFeedRequested>(Channel::Ordered)
            .add_systems(
                Update,
                (
                    ensure_reaction_vessels.before(crate::containers::dress_containers),
                    handle_commands,
                    handle_mixer_feed,
                    tick_benches,
                )
                    .chain()
                    .after(crate::world_state::RestorePhysicalWorld)
                    .before(crate::machines::tick_reactions)
                    .before(crate::machines::cool_to_ambient)
                    .run_if(crate::net::is_authority)
                    .run_if(in_state(AppState::Playing)),
            )
            .add_systems(
                Update,
                hide_fixed_pickup.run_if(in_state(AppState::Playing)),
            )
            .add_plugins((presentation::BenchPresentationPlugin, ui::BenchUiPlugin));
    }
}

pub(crate) fn fixed_reaction(slot: Option<&InBench>) -> bool {
    slot.is_some_and(|s| s.socket == BenchSocket::Reaction)
}

fn hide_fixed_pickup(
    mut commands: Commands,
    slots: Query<(Entity, &InBench), With<crate::interaction::Interactable>>,
) {
    for (entity, slot) in &slots {
        if fixed_reaction(Some(slot)) {
            commands
                .entity(entity)
                .remove::<crate::interaction::Interactable>();
        }
    }
}

pub(crate) fn ensure_reaction_vessels(world: &mut World) {
    let benches: Vec<_> = world
        .query_filtered::<(Entity, &Transform), With<BenchState>>()
        .iter(world)
        .map(|(e, t)| (e, *t))
        .collect();
    for (bench, at) in benches {
        if let Some(existing) = socket_item(world, bench, BenchSocket::Reaction) {
            // Adopt an old loaded batch without changing its identity or evidence.
            if world
                .get::<Container>(existing)
                .is_some_and(|c| c.kind != ContainerKind::LargeBeaker)
            {
                let mut old = world.get::<Container>(existing).unwrap().solution.clone();
                let mut fixed = Container::new(ContainerKind::LargeBeaker);
                let amount = old.total_volume();
                old.transfer_to(&mut fixed.solution, amount);
                let children = world
                    .get::<Children>(existing)
                    .map(|c| c.iter().collect::<Vec<_>>())
                    .unwrap_or_default();
                for child in children {
                    world.despawn(child);
                }
                world
                    .entity_mut(existing)
                    .remove::<Container>()
                    .insert(fixed);
            }
            world
                .entity_mut(existing)
                .remove::<crate::interaction::Interactable>();
            continue;
        }
        if world
            .get_resource::<crate::world_state::PendingWorldState>()
            .is_some_and(|p| {
                p.has_pending_bench_reaction(
                    at.translation,
                    world.get::<crate::lab::MachineSpotId>(bench),
                )
            })
        {
            continue;
        }
        world.spawn((
            Container::new(ContainerKind::LargeBeaker),
            InBench {
                bench,
                socket: BenchSocket::Reaction,
            },
            Transform::from_translation(
                at.translation
                    + at.rotation * BenchSocket::Reaction.vessel_offset(ContainerKind::LargeBeaker),
            ),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

fn socket_item(world: &mut World, bench: Entity, socket: BenchSocket) -> Option<Entity> {
    world
        .query::<(Entity, &InBench)>()
        .iter(world)
        .find_map(|(e, s)| (s.bench == bench && s.socket == socket).then_some(e))
}

fn handle_commands(world: &mut World, mut cursor: Local<MessageCursor<FromClient<BenchCommand>>>) {
    let requests: Vec<_> = cursor
        .read(world.resource::<Messages<FromClient<BenchCommand>>>())
        .cloned()
        .collect();
    for request in requests {
        let Some(actor) = world
            .query::<(Entity, &Chemist)>()
            .iter(world)
            .find_map(|(e, c)| (c.client == request.client_id).then_some(e))
        else {
            continue;
        };
        let cmd = &request.message;
        if !world
            .get::<Machine>(cmd.bench)
            .is_some_and(|m| m.kind == MachineKind::SynthesisBench && m.disabled_for <= 0.0)
            || world
                .get::<crate::body::Body>(actor)
                .is_some_and(|b| b.0.collapsed)
            || world
                .get::<crate::body::Bloodstream>(actor)
                .is_some_and(|b| b.0.incapacitated())
            || !world
                .get::<InteractionMode>(actor)
                .is_some_and(|m| m.claimed_machine() == Some(cmd.bench))
        {
            continue;
        }
        let Some(at) = world.get::<Transform>(cmd.bench).copied() else {
            continue;
        };
        if !world
            .get::<Transform>(actor)
            .is_some_and(|a| a.translation.distance(at.translation) < 3.2)
        {
            continue;
        }
        let control = cmd.action.control();
        if !world
            .get::<BenchState>(cmd.bench)
            .is_some_and(|s| s.revisions[control] == cmd.revision)
        {
            continue;
        }
        if world.get::<Access>(cmd.bench).is_none() {
            world.entity_mut(cmd.bench).insert(Access::default());
        }
        let now = world.resource::<Time>().elapsed_secs_f64();
        let allowed = {
            let mut access = world.get_mut::<Access>(cmd.bench).unwrap();
            let stale = access.nonces.get(&actor).is_some_and(|n| *n >= cmd.nonce);
            let occupied = access
                .leases
                .get(&(control as u8))
                .is_some_and(|(e, t)| *e != actor && *t > now);
            if stale || occupied {
                false
            } else {
                access.nonces.insert(actor, cmd.nonce);
                access.leases.insert(control as u8, (actor, now + 0.75));
                true
            }
        };
        if !allowed {
            continue;
        }
        let mut state = world.get::<BenchState>(cmd.bench).unwrap().clone();
        let catalog = world.resource::<BenchCatalog>().clone();
        let held = world
            .query::<(Entity, &HeldBy, &InventorySlot)>()
            .iter(world)
            .find_map(|(e, h, s)| {
                let active = world
                    .get::<crate::containers::ActiveHand>(actor)
                    .copied()
                    .unwrap_or_default();
                (h.0 == actor
                    && s.owner == actor
                    && s.slot == crate::containers::CarrySlot::Hand(active.0))
                .then_some(e)
            });
        let reaction = socket_item(world, cmd.bench, BenchSocket::Reaction);
        match cmd.action.clone() {
            BenchAction::Load { socket, from } => {
                let from = from.unwrap_or_else(|| {
                    crate::containers::CarrySlot::Hand(
                        world
                            .get::<crate::containers::ActiveHand>(actor)
                            .copied()
                            .unwrap_or_default()
                            .0,
                    )
                });
                let incoming = world
                    .query::<(Entity, &InventorySlot)>()
                    .iter(world)
                    .find_map(|(e, s)| (s.owner == actor && s.slot == from).then_some(e));
                if let Some(item) = incoming.filter(|e| {
                    world.get::<Container>(*e).is_some_and(|c| {
                        matches!(c.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
                    })
                }) {
                    if socket == BenchSocket::Reaction {
                        let Some(destination) = reaction else {
                            continue;
                        };
                        let amount = world
                            .get::<Container>(item)
                            .unwrap()
                            .solution
                            .total_volume();
                        if !transfer(world, item, destination, amount).is_positive() {
                            continue;
                        }
                        note_loader(world, destination, actor);
                    } else {
                        if let Some(previous) = socket_item(world, cmd.bench, socket) {
                            let mut previous = world.entity_mut(previous);
                            previous
                                .remove::<(InBench, ChildOf)>()
                                .insert(InventorySlot {
                                    owner: actor,
                                    slot: from,
                                });
                            if from.is_hand() {
                                previous.insert(HeldBy(actor));
                            } else {
                                previous.remove::<HeldBy>();
                            }
                        }
                        if socket.index() < 2 {
                            state.feeds[socket.index()].running = false;
                        } else if socket == BenchSocket::Reaction {
                            for feed in &mut state.feeds {
                                feed.running = false;
                            }
                            state.collection.running = false;
                        }
                        let offset =
                            socket.vessel_offset(world.get::<Container>(item).unwrap().kind);
                        world
                            .entity_mut(item)
                            .remove::<(HeldBy, InventorySlot, ChildOf)>()
                            .insert((
                                InBench {
                                    bench: cmd.bench,
                                    socket,
                                },
                                Transform::from_translation(at.translation + at.rotation * offset),
                            ));
                        if let Some(mut by) = world.get_mut::<LoadedBy>(item) {
                            if !by.0.contains(&actor) {
                                by.0.push(actor);
                            }
                        } else {
                            world.entity_mut(item).insert(LoadedBy(vec![actor]));
                        }
                    }
                }
            }
            BenchAction::Eject(socket) => {
                if socket == BenchSocket::Reaction {
                    continue;
                }
                if let Some(item) = socket_item(world, cmd.bench, socket) {
                    if socket.index() < 2 {
                        state.feeds[socket.index()].running = false;
                    }
                    let active = world
                        .get::<crate::containers::ActiveHand>(actor)
                        .copied()
                        .unwrap_or_default();
                    let occupied: Vec<_> = world
                        .query::<&InventorySlot>()
                        .iter(world)
                        .filter(|s| s.owner == actor)
                        .map(|s| s.slot)
                        .collect();
                    let preferred = crate::containers::CarrySlot::Hand(active.0);
                    let free = std::iter::once(preferred)
                        .chain(crate::containers::all_carry_slots())
                        .find(|s| !occupied.contains(s));
                    if let Some(slot) = free {
                        let mut e = world.entity_mut(item);
                        e.remove::<InBench>()
                            .insert(InventorySlot { owner: actor, slot });
                        if slot.is_hand() {
                            e.insert(HeldBy(actor));
                        }
                    } else {
                        let half_height =
                            world.get::<Container>(item).unwrap().kind.dimensions().1 * 0.5;
                        world.entity_mut(item).remove::<InBench>().insert(
                            Transform::from_translation(
                                at.translation
                                    + at.rotation
                                        * Vec3::new(socket.offset().x, 0.48 + half_height, 0.32),
                            ),
                        );
                    }
                }
            }
            BenchAction::Feed {
                index,
                running,
                rate,
                target,
            } => {
                if index > 1 || !rate.is_finite() || rate <= 0.0 {
                    continue;
                }
                let pump = state.has(BenchModuleKind::DualFeed)
                    || (index == 0 && state.has(BenchModuleKind::DosingPump));
                if target.is_some_and(|t| !t.is_positive()) || (target.is_some() && !pump) {
                    continue;
                }
                if running
                    && (reaction.is_none()
                        || socket_item(world, cmd.bench, BenchSocket::ALL[index as usize])
                            .is_none())
                {
                    continue;
                }
                let delivered = if running && !state.feeds[index as usize].running {
                    Units::ZERO
                } else {
                    state.feeds[index as usize].delivered
                };
                state.feeds[index as usize] = MeteredFlow {
                    rate: rate.min(if pump {
                        catalog.pump_rate
                    } else {
                        catalog.gravity_rate
                    }),
                    target,
                    delivered,
                    running,
                };
            }
            BenchAction::Thermal { target, powered } => {
                if !target.is_finite() {
                    continue;
                }
                let range = if target < Kelvin::AMBIENT.0
                    || (target == Kelvin::AMBIENT.0
                        && !state.has(BenchModuleKind::HeatPlate)
                        && state.has(BenchModuleKind::CoolingCoil))
                {
                    if !state.has(BenchModuleKind::CoolingCoil) {
                        continue;
                    }
                    catalog.cooling_range
                } else {
                    if !state.has(BenchModuleKind::HeatPlate) && powered {
                        continue;
                    }
                    catalog.heating_range
                };
                state.temperature = target.clamp(range.0, range.1);
                state.powered = powered;
            }
            BenchAction::Buffer { acidic } => {
                if let Some(entity) = reaction {
                    let report = world.resource_scope(|world, db: Mut<ChemDb>| {
                        world
                            .get_mut::<Container>(entity)
                            .unwrap()
                            .mutate(&db, |s| {
                                s.buffer_ph(
                                    if acidic { -1.0 } else { 1.0 },
                                    crate::machines::BUFFER_PURITY_COST,
                                );
                            })
                            .1
                    });
                    if let Some(event) = ReactionsFired::from_report(entity, &report) {
                        world.write_message(event);
                    }
                }
            }
            BenchAction::Collect(amount) => {
                if amount.is_zero() {
                    state.collection.running = false;
                } else if amount.is_positive()
                    && amount <= Units::whole(100)
                    && reaction.is_some()
                    && socket_item(world, cmd.bench, BenchSocket::Collection).is_some()
                {
                    let delivered = if state.collection.running {
                        state.collection.delivered
                    } else {
                        Units::ZERO
                    };
                    state.collection = MeteredFlow {
                        rate: 4.0,
                        target: Some(amount),
                        delivered,
                        running: true,
                    };
                } else {
                    continue;
                }
            }
            BenchAction::Install => {
                if let Some(item) = held {
                    if let Some(kit) = world.get::<BenchModuleKit>(item).copied() {
                        if state.has(kit.0) {
                            continue;
                        }
                        state.modules[kit.0.index()] = true;
                        world.despawn(item);
                    }
                }
            }
        }
        state.revisions[control] = state.revisions[control].wrapping_add(1);
        world.entity_mut(cmd.bench).insert(state);
        world.write_message(crate::audio::EmitWorldSfx::new(
            crate::audio::Sfx::GlassClunk,
            at.translation,
        ));
        let control_point = match &cmd.action {
            BenchAction::Load { socket, .. } | BenchAction::Eject(socket) => socket.offset(),
            BenchAction::Feed { index, .. } => BenchSocket::ALL[*index as usize].offset(),
            _ => BenchSocket::Reaction.offset(),
        };
        let cue = crate::stagecraft::ActionCue {
            actor,
            item: None,
            kind: crate::stagecraft::ActionKind::Apply,
            target: at.translation + at.rotation * control_point,
        };
        crate::stagecraft::action(&mut world.commands(), cue);
    }
}

fn transfer(world: &mut World, source: Entity, destination: Entity, amount: Units) -> Units {
    if source == destination {
        return Units::ZERO;
    }
    let Some(mut from) = world.get::<Container>(source).map(|c| c.solution.clone()) else {
        return Units::ZERO;
    };
    let Some(mut to) = world
        .get::<Container>(destination)
        .map(|c| c.solution.clone())
    else {
        return Units::ZERO;
    };
    let actual = from.transfer_to(&mut to, amount);
    if actual.is_positive() {
        transfer_evidence(world, source, destination);
        let empty = from.is_empty();
        world.get_mut::<Container>(source).unwrap().solution = from;
        if empty {
            world.entity_mut(source).remove::<(
                crate::knowledge::mastery::ManufacturingBatch,
                BenchAgitation,
            )>();
        }
        let report = chem_sim::resolve_step(&mut to, &world.resource::<ChemDb>().reactions, 0.0);
        world.get_mut::<Container>(destination).unwrap().solution = to;
        if let Some(event) = ReactionsFired::from_report(destination, &report) {
            world.write_message(event);
        }
    }
    actual
}

fn note_loader(world: &mut World, entity: Entity, actor: Entity) {
    if world
        .get::<LoadedBy>(entity)
        .is_some_and(|l| l.0.contains(&actor))
    {
        return;
    }
    if let Some(mut loaded) = world.get_mut::<LoadedBy>(entity) {
        loaded.0.push(actor);
    } else {
        world.entity_mut(entity).insert(LoadedBy(vec![actor]));
    }
}

fn transfer_evidence(world: &mut World, source: Entity, destination: Entity) {
    let actors = world
        .get::<LoadedBy>(source)
        .map(|l| l.0.clone())
        .unwrap_or_default();
    for actor in actors {
        note_loader(world, destination, actor);
    }
    if let Some(active) = world.get::<BenchAgitation>(source).cloned() {
        let mut combined = world
            .get::<BenchAgitation>(destination)
            .map(|a| a.0.clone())
            .unwrap_or_default();
        combined.merge(&active.0);
        world
            .entity_mut(destination)
            .insert(BenchAgitation(combined));
    }
}

fn tick_benches(world: &mut World) {
    let dt = world.resource::<Time>().delta_secs().min(2.0);
    let catalog = world.resource::<BenchCatalog>().clone();
    world.resource_scope(|world, db: Mut<ChemDb>| {
        let benches: Vec<_> = world
            .query_filtered::<Entity, With<BenchState>>()
            .iter(world)
            .collect();
        for bench in benches {
            let original = world.get::<BenchState>(bench).unwrap().clone();
            let mut state = original.clone();
            let disabled = world
                .get::<Machine>(bench)
                .is_some_and(|m| m.disabled_for > 0.0);
            if disabled {
                for f in &mut state.feeds {
                    f.running = false;
                }
                state.powered = false;
                state.collection.running = false;
                state.flowing = [Units::ZERO; 3];
            }
            state.clock += dt;
            let sockets = BenchSocket::ALL.map(|s| socket_item(world, bench, s));
            while state.clock + 0.000001 >= 0.1 {
                state.clock = (state.clock - 0.1).max(0.0);
                state.flowing = [Units::ZERO; 3];
                // Check preparation before either stream reaches the reactor.
                // Open valves alone are not evidence of agitation.
                let preparation = sockets[0]
                    .zip(sockets[1])
                    .filter(|_| state.feeds.iter().all(|feed| feed.running))
                    .map(|(a, b)| {
                        db.reactions.activate_agitation(
                            &world.get::<Container>(a).unwrap().solution,
                            &world.get::<Container>(b).unwrap().solution,
                        )
                    })
                    .filter(|activation| !activation.is_empty());
                // One side already waiting in the reactor, the other poured
                // over it, agitates too: the Mixing Chamber's pour of one
                // beaker into the other, here as a stream.
                let pours = [0, 1].map(|i| {
                    sockets[i]
                        .zip(sockets[2])
                        .filter(|_| state.feeds[i].running)
                        .map(|(feed, reactor)| {
                            db.reactions.activate_pour(
                                &world.get::<Container>(feed).unwrap().solution,
                                &world.get::<Container>(reactor).unwrap().solution,
                            )
                        })
                        .filter(|activation| !activation.is_empty())
                });
                for i in 0..2 {
                    if let (Some(source), Some(destination)) = (sockets[i], sockets[2]) {
                        let mut from = world.get::<Container>(source).unwrap().solution.clone();
                        let mut to = world
                            .get::<Container>(destination)
                            .unwrap()
                            .solution
                            .clone();
                        let color = from.color(&db.reagents);
                        let moved = state.feeds[i].step(&mut from, &mut to, 0.1);
                        if moved.is_positive() {
                            state.flow_colors[i] = color;
                        }
                        if moved.is_positive() {
                            transfer_evidence(world, source, destination);
                            world.get_mut::<Container>(source).unwrap().solution = from;
                            world.get_mut::<Container>(destination).unwrap().solution = to;
                        }
                        state.flowing[i] = moved;
                    } else {
                        state.feeds[i].running = false;
                    }
                }
                let paired_flow = state.flowing[..2].iter().all(|moved| moved.is_positive());
                // A stream still entering keeps its batch's preparation, even
                // once what is left in the feed is below a side's measure.
                let fed = state.flowing[..2].iter().any(|moved| moved.is_positive());
                let mut prepared = chem_sim::ReactionActivation::default();
                for (i, pour) in pours.iter().enumerate() {
                    if let Some(pour) = pour.as_ref().filter(|_| state.flowing[i].is_positive()) {
                        prepared.merge(pour);
                    }
                }
                if let Some(preparation) = preparation.filter(|_| paired_flow) {
                    prepared.merge(&preparation);
                }
                if !prepared.is_empty() {
                    if let Some(destination) = sockets[2] {
                        let mut activation = world
                            .get::<BenchAgitation>(destination)
                            .map(|a| a.0.clone())
                            .unwrap_or_default();
                        activation.merge(&prepared);
                        if world
                            .get::<BenchAgitation>(destination)
                            .is_none_or(|a| a.0 != activation)
                        {
                            world
                                .entity_mut(destination)
                                .insert(BenchAgitation(activation));
                        }
                    }
                }
                if let (Some(source), Some(destination)) = (sockets[2], sockets[3]) {
                    let mut from = world.get::<Container>(source).unwrap().solution.clone();
                    let mut to = world
                        .get::<Container>(destination)
                        .unwrap()
                        .solution
                        .clone();
                    let color = from.color(&db.reagents);
                    let moved = state.collection.step(&mut from, &mut to, 0.1);
                    if moved.is_positive() {
                        state.flow_colors[2] = color;
                    }
                    if moved.is_positive() {
                        transfer_evidence(world, source, destination);
                        let empty = from.is_empty();
                        world.get_mut::<Container>(source).unwrap().solution = from;
                        world.get_mut::<Container>(destination).unwrap().solution = to;
                        if empty {
                            world
                                .entity_mut(source)
                                .remove::<crate::knowledge::mastery::ManufacturingBatch>();
                            // Collection may empty the reactor between doses.
                            // Continuous feeding still owns its preparation.
                            if !fed {
                                world.entity_mut(source).remove::<BenchAgitation>();
                            }
                        }
                    }
                    state.flowing[2] = moved;
                } else {
                    state.collection.running = false;
                }
                for (i, entity) in sockets
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, e)| e.map(|e| (i, e)))
                {
                    let activation = world.get::<BenchAgitation>(entity).cloned();
                    let mut c = world.get_mut::<Container>(entity).unwrap();
                    let before = c.solution.temperature;
                    let volume = c.solution.total_volume().as_f32();
                    let (target, response) = if i == 2 && state.powered {
                        (
                            state.temperature,
                            catalog.thermal_response * (50.0 / volume.max(50.0)),
                        )
                    } else {
                        (Kelvin::AMBIENT.0, catalog.ambient_response)
                    };
                    let solution = &mut c.bypass_change_detection().solution;
                    solution.temperature =
                        chem_sim::approach(solution.temperature, Kelvin(target), response, 0.1);
                    let report = if let Some(active) = &activation {
                        chem_sim::resolve_step_with_activation(
                            solution,
                            &db.reactions,
                            0.1,
                            &active.0,
                        )
                    } else {
                        chem_sim::resolve_step(solution, &db.reactions, 0.1)
                    };
                    let finished = activation
                        .as_ref()
                        .is_some_and(|a| !db.reactions.activation_pending(solution, &a.0))
                        // Keep preparation across small feed quanta, including
                        // the tail below the recipe's initial preparation minimum.
                        && !(i == 2 && fed);
                    if report.reacted()
                        || !report.effects.is_empty()
                        || (solution.temperature.0 - before.0).abs() > 0.01
                    {
                        c.set_changed();
                    }
                    if finished {
                        world.entity_mut(entity).remove::<BenchAgitation>();
                    }
                    publish(world, entity, report, &db);
                }
            }
            let mut visible_original = original;
            visible_original.clock = state.clock;
            let changed = visible_original != state;
            let mut current = world.get_mut::<BenchState>(bench).unwrap();
            *current.bypass_change_detection() = state;
            if changed {
                current.set_changed();
            }
        }
    });
    tick_mixer_feeds(world, dt);
}

fn handle_mixer_feed(
    world: &mut World,
    mut cursor: Local<MessageCursor<FromClient<MixerFeedRequested>>>,
) {
    let requests: Vec<_> = cursor
        .read(world.resource::<Messages<FromClient<MixerFeedRequested>>>())
        .cloned()
        .collect();
    for request in requests {
        let Some(actor) = world
            .query::<(Entity, &Chemist)>()
            .iter(world)
            .find_map(|(e, c)| (c.client == request.client_id).then_some(e))
        else {
            continue;
        };
        let r = request.message;
        if world
            .get::<crate::machines::AgitationRun>(r.machine)
            .is_some()
        {
            continue;
        }
        if !world.get::<Machine>(r.machine).is_some_and(|m| {
            m.kind == MachineKind::MixingChamber
                && m.in_use_by == Some(actor)
                && m.disabled_for <= 0.0
        }) || world
            .get::<crate::body::Body>(actor)
            .is_some_and(|b| b.0.collapsed)
            || world
                .get::<crate::body::Bloodstream>(actor)
                .is_some_and(|b| b.0.incapacitated())
            || !r.rate.is_finite()
            || r.rate <= 0.0
            || !r.amount.is_positive()
            || r.amount > Units::whole(300)
        {
            continue;
        }
        world.entity_mut(r.machine).insert(MixerFeed {
            flow: MeteredFlow {
                rate: r.rate.clamp(0.1, 8.0),
                target: Some(r.amount),
                delivered: Units::ZERO,
                running: r.running,
            },
            clock: 0.0,
        });
    }
}

fn tick_mixer_feeds(world: &mut World, dt: f32) {
    world.init_resource::<MeteredPass>();
    {
        let mut pass = world.resource_mut::<MeteredPass>();
        pass.containers.clear();
        pass.buffers.clear();
    }
    world.resource_scope(|world, db: Mut<ChemDb>| {
        let mixers: Vec<_> = world
            .query::<(Entity, &MixerFeed)>()
            .iter(world)
            .map(|(e, f)| (e, f.clone()))
            .collect();
        for (machine, mut feed) in mixers {
            if world
                .get::<crate::machines::AgitationRun>(machine)
                .is_some()
            {
                continue;
            }
            if world.get::<crate::machines::Buffer>(machine).is_none() {
                continue;
            }
            if world
                .get::<Machine>(machine)
                .is_some_and(|m| m.disabled_for > 0.0)
            {
                feed.flow.running = false;
            }
            let source = world
                .query::<(Entity, &crate::containers::InSlot)>()
                .iter(world)
                .find_map(|(e, s)| (s.0 == machine).then_some(e));
            {
                let mut pass = world.resource_mut::<MeteredPass>();
                pass.buffers.insert(machine);
                if let Some(source) = source {
                    pass.containers.insert(source);
                }
            }
            feed.clock += dt;
            while feed.clock + 0.000001 >= 0.1 {
                feed.clock = (feed.clock - 0.1).max(0.0);
                let mut to = world
                    .get::<crate::machines::Buffer>(machine)
                    .unwrap()
                    .0
                    .clone();
                if let Some(source) = source {
                    let mut from = world.get::<Container>(source).unwrap().solution.clone();
                    let moved = feed.flow.step(&mut from, &mut to, 0.1);
                    if moved.is_positive() {
                        transfer_evidence(world, source, machine);
                    }
                    from.temperature = chem_sim::approach(
                        from.temperature,
                        Kelvin::AMBIENT,
                        crate::machines::AMBIENT_RATE,
                        0.1,
                    );
                    let active = world.get::<BenchAgitation>(source).cloned();
                    let report = if let Some(a) = &active {
                        chem_sim::resolve_step_with_activation(&mut from, &db.reactions, 0.1, &a.0)
                    } else {
                        chem_sim::resolve_step(&mut from, &db.reactions, 0.1)
                    };
                    if active
                        .as_ref()
                        .is_some_and(|a| !db.reactions.activation_pending(&from, &a.0))
                    {
                        world.entity_mut(source).remove::<BenchAgitation>();
                    }
                    world.get_mut::<Container>(source).unwrap().solution = from;
                    publish(world, source, report, &db);
                } else {
                    feed.flow.running = false;
                }
                to.temperature = chem_sim::approach(
                    to.temperature,
                    Kelvin::AMBIENT,
                    crate::machines::AMBIENT_RATE,
                    0.1,
                );
                let active = world.get::<BenchAgitation>(machine).cloned();
                let report = if let Some(a) = &active {
                    chem_sim::resolve_step_with_activation(&mut to, &db.reactions, 0.1, &a.0)
                } else {
                    chem_sim::resolve_step(&mut to, &db.reactions, 0.1)
                };
                if active
                    .as_ref()
                    .is_some_and(|a| !db.reactions.activation_pending(&to, &a.0))
                {
                    world.entity_mut(machine).remove::<BenchAgitation>();
                }
                world.get_mut::<crate::machines::Buffer>(machine).unwrap().0 = to;
                publish(world, machine, report, &db);
            }
            let changed = world
                .get::<MixerFeed>(machine)
                .is_none_or(|f| f.flow != feed.flow);
            let mut current = world.get_mut::<MixerFeed>(machine).unwrap();
            *current.bypass_change_detection() = feed;
            if changed {
                current.set_changed();
            }
        }
    });
}

pub fn spawn_module(commands: &mut Commands, kind: BenchModuleKind) -> Entity {
    commands
        .spawn((
            BenchModuleKit(kind),
            crate::interaction::Interactable::new(kind.label()),
            Transform::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

/// Physical progress is immediate; a public method chimes once per charge.
fn publish(world: &mut World, entity: Entity, report: chem_sim::ResolveReport, db: &ChemDb) {
    let mut ledger = world
        .get::<crate::knowledge::mastery::ManufacturingBatch>(entity)
        .cloned()
        .unwrap_or_default();
    let mut chime = false;
    for event in &report.events {
        chime |= ledger
            .announced
            .insert(db.reactions.get(event.reaction).key.clone());
    }
    if !ledger.announced.is_empty() {
        world.entity_mut(entity).insert(ledger);
    }
    if let Some(mut event) = ReactionsFired::from_report(entity, &report) {
        event.chime = chime || report.events.is_empty();
        world.write_message(event);
    }
}
