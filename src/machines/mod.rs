//! Lab machines and the actions they perform.
//!
//! Panels never touch state directly. They emit the messages below and the
//! systems here apply them, so co-op can replicate actions later without
//! rewriting any UI.

use std::collections::HashSet;

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::thermal::approach;
use chem_sim::{Kelvin, ReactionActivation, ReagentId, Solution, Units};
use serde::{Deserialize, Serialize};

use crate::audio::{emit_world_sfx, EmitWorldSfx, Sfx};
use crate::body::ApplyHeldRequested;
use crate::chem_data::ChemDb;
#[cfg(test)]
use crate::containers::Hand;
use crate::containers::{
    active_hand_item, free_carry_slot, item_in_hand, set_down_lift, spaces, spawn_container,
    stack_key_of, ActiveHand, CarrySlot, Container, ContainerKind, HeldBy, InSlot, InSlotB,
    InSlotC, InventorySlot, StackKey, StackParts, Stored,
};
use crate::coop_signals::{container_moved, ContainerMove};
use crate::interaction::{InteractRequested, InteractionMode, MachineOpened};
use crate::knowledge::Knowledge;
use crate::lab::Solid;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::produce::{Produce, ProduceCatalog};
use crate::AppState;

mod access;
pub(crate) mod hplc;
pub(crate) mod packaging;
pub(crate) mod tanks;
pub use packaging::ContainerStock;

pub struct MachinePlugin;

impl Plugin for MachinePlugin {
    fn build(&self, app: &mut App) {
        // Every action a chemist can take is a client message: the panel asks,
        // the server decides. `ReactionsFired` stays local because it is a
        // server-side consequence, not a request.
        app.add_mapped_client_message::<DispenseRequested>(Channel::Ordered)
            .add_mapped_client_message::<AdjustPhRequested>(Channel::Ordered)
            .add_mapped_client_message::<EjectRequested>(Channel::Ordered)
            .add_mapped_client_message::<LoadRequested>(Channel::Ordered)
            .add_mapped_client_message::<EmptyRequested>(Channel::Ordered)
            .add_mapped_client_message::<TakeRequested>(Channel::Ordered)
            .add_client_message::<CombineHandsRequested>(Channel::Ordered)
            .add_mapped_client_message::<PackageRequested>(Channel::Ordered)
            .add_mapped_client_message::<PackagerPourRequested>(Channel::Ordered)
            .add_mapped_client_message::<packaging::UseStagedBeaker>(Channel::Ordered)
            .add_mapped_client_message::<tanks::TankRequested>(Channel::Ordered)
            .add_mapped_client_message::<AnalyzeRequested>(Channel::Ordered)
            .add_mapped_client_message::<PurifyRequested>(Channel::Ordered)
            .add_mapped_client_message::<GrindRequested>(Channel::Ordered)
            .add_mapped_client_message::<SetTargetTemperature>(Channel::Ordered)
            .add_mapped_client_message::<SetHeaterPower>(Channel::Ordered)
            .add_mapped_client_message::<SetDispenseAmount>(Channel::Ordered)
            .init_resource::<access::MachineVisitIds>()
            .add_message::<ReactionsFired>()
            .add_message::<EmitWorldSfx>()
            .add_systems(
                Update,
                (
                    (
                        recover_from_emp,
                        access::maintain_access.after(crate::player::despawn_leaving_chemists),
                        handle_machine_interact,
                        handle_dispense,
                        handle_combine_hands,
                        (handle_package, finish_fills, handle_rack).chain(),
                        handle_analyze,
                        handle_purify,
                        handle_grind,
                        (
                            handle_eject,
                            handle_load,
                            packaging::use_staged_beaker,
                            handle_packager_pour,
                        )
                            .chain(),
                        handle_take,
                        handle_empty,
                        handle_thermostat_controls,
                        handle_overclock_use,
                        tick_overclock,
                        apply_thermostats,
                        cool_to_ambient,
                        // Last: everything above is a change to a beaker, and this
                        // is what carries whatever that change *started* forward
                        // in time. Running it first would step a batch before the
                        // frame's pours had gone in.
                        tick_reactions.before(crate::hazards::ReactionHazards),
                    )
                        .chain()
                        // Authority: server, listen server, or singleplayer.
                        .run_if(is_authority),
                    // Presentation, everywhere: `Overclock` is a pickable prop
                    // that spawns mid-game, not a map-fixture machine, so it
                    // needs the same spawn(authority)/dress(everywhere) split
                    // every other pickable thing in the lab already uses.
                    dress_overclock,
                    // Outside the chain above, which is at bevy's tuple limit.
                    handle_adjust_ph.before(tick_reactions).run_if(is_authority),
                    // After `handle_dispense`, which applies a newly chosen
                    // amount: a draw sent alongside it uses that amount.
                    tanks::handle_tank
                        .after(handle_dispense)
                        .before(tick_reactions)
                        .run_if(is_authority),
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// Which piece of equipment this is.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum MachineKind {
    /// The acquisition machine: turns unlocked reagents into a loaded beaker.
    ChemMaster5000,
    /// Fills a chosen container straight from the loaded beaker, drawing the
    /// empty container from its own stock. Saves and maps written before the
    /// rename still say `MixingChamber`.
    #[serde(alias = "MixingChamber")]
    Packager,
    Grinder,
    Analyzer,
    DeliveryWindow,
    /// Every department's standing, what each values, and live requisitions.
    StandingBoard,
    /// Heats and cools a loaded container toward a dialled-in temperature.
    ///
    /// The only machine that does nothing on its own: it changes the conditions
    /// and lets the chemistry decide what that means.
    ReactionChamber,
    /// Shelf space. Holds anything a chemist can carry, and hands it back.
    ///
    /// A machine rather than a thing of its own so it inherits the whole
    /// existing apparatus: the claim that stops two chemists reaching into it
    /// at once, the panel, and the walk-up-and-press-E that every other machine
    /// already teaches. Nothing about it knows what a beaker is, which is the
    /// point — it stores whatever exists now and whatever gets added later.
    Locker,
    /// A department's donation box: bottles loaded here are sent together to
    /// that department's staff, who judge them (`utility_ai::aid`). Which
    /// department is the machine's [`IntakeDepartment`]. Older world
    /// snapshots call Medical's `MedicalSupplyIntake`.
    #[serde(alias = "MedicalSupplyIntake")]
    SupplyIntake,
    /// Where deliveries to the lab are posted. A locker nothing can be put
    /// into by hand; see [`crate::mailbox`].
    Mailbox,
    SynthesisBench,
    /// Open shelves of clean beakers between the ChemMasters. No panel: the
    /// beakers on it are real and picked up like any other, and pressing it
    /// with one in hand puts that one back emptied (`handle_rack`).
    GlasswareRack,
}

impl MachineKind {
    pub(crate) fn has_shared_panel(self) -> bool {
        !matches!(self, Self::SynthesisBench | Self::GlasswareRack)
    }

    /// Every equipment kind. Authored map spots may repeat a kind (the paired
    /// ChemMaster 5000/mixer lanes do); this list is the code-owned catalogue used
    /// for geometry, fittings and legacy placement coverage.
    pub const ALL: [MachineKind; 12] = [
        MachineKind::ChemMaster5000,
        MachineKind::Packager,
        MachineKind::Grinder,
        MachineKind::Analyzer,
        MachineKind::DeliveryWindow,
        MachineKind::StandingBoard,
        MachineKind::ReactionChamber,
        MachineKind::Locker,
        MachineKind::SupplyIntake,
        MachineKind::Mailbox,
        MachineKind::SynthesisBench,
        MachineKind::GlasswareRack,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MachineKind::ChemMaster5000 => "ChemMaster 5000",
            MachineKind::Packager => "Packager",
            MachineKind::Grinder => "Reagent Grinder",
            MachineKind::Analyzer => "Sample Analyzer",
            MachineKind::DeliveryWindow => "Delivery Window",
            MachineKind::StandingBoard => "Standing Board",
            MachineKind::ReactionChamber => "Reaction Chamber",
            MachineKind::Locker => "Storage Locker",
            MachineKind::SupplyIntake => "Supply intake",
            MachineKind::Mailbox => "Mailbox",
            MachineKind::SynthesisBench => "Synthesis bench",
            MachineKind::GlasswareRack => "Glassware rack",
        }
    }
}

/// A reaction chamber's dial.
///
/// Replicated: both chemists have to see what the other has set it to, or the
/// second one to walk up cooks the batch by accident.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thermostat {
    pub target: Kelvin,
    pub powered: bool,
}

impl Default for Thermostat {
    fn default() -> Self {
        Thermostat {
            target: Kelvin::AMBIENT,
            powered: false,
        }
    }
}

/// The dial's ends.
///
/// 100K below `ice`'s 273K cutoff and 100K above `chlorine_trifluoride`'s
/// 500K overheat threshold — the lowest and highest temperatures anything in
/// the data actually gates on, with margin on both sides. Used to be six
/// fixed preset buttons rather than a continuous dial: the panel is worked
/// with the mouse cursor freed the same way the settings screen is (see
/// `interaction::panel_input`), so a drag control turned out to work fine —
/// the "crosshair" concern that ruled it out originally no longer applies.
pub const TEMPERATURE_MIN: f32 = 100.0;
pub const TEMPERATURE_MAX: f32 = 1000.0;

/// Fraction of the remaining gap a powered chamber closes per second.
///
/// Deliberately unhurried. From room temperature this reaches phlogiston's
/// 374K in about 7 seconds dialled to 400K, 3.7s at 450K and 2.5s at 500K —
/// so the target is a real speed-against-control decision, and there is time to
/// watch the readout climb and change your mind. At 0.55 the whole thing was
/// over in under two seconds and the machine may as well have been a button.
const CHAMBER_RATE: f32 = 0.18;

/// The same, for a container sitting out in the room.
///
/// Far slower, so a hot beaker stays useful long enough to carry to the
/// Mixing Chamber — but not forever. This is the clock a chemist is racing.
pub(crate) const AMBIENT_RATE: f32 = 0.06;

/// A held, rechargeable tool bought from Tech Lindqvist that temporarily
/// pushes a Reaction Chamber's heating rate. Composes with [`HeldBy`]
/// without being a [`Container`] — it holds no `Solution` and wants none of
/// `ContainerKind`'s dose semantics — mirroring `rogue_security::Deterrent`
/// exactly. Replicated: nothing about who holds a tool is secret, unlike an
/// illicit visit.
#[derive(Component, Clone, Copy, Serialize, Deserialize)]
pub struct Overclock {
    pub charges: u32,
}

/// How many charges one purchase is worth — matches `rogue_security::
/// DETERRENT_CHARGES`. Repurchasing tops an existing tool up by this amount
/// rather than spawning a second one; see `shift::apply_npc_requisition`'s
/// `LindqvistOverclock` arm, the only caller of [`spawn_overclock`].
pub const OVERCLOCK_CHARGES: u32 = 2;

/// Marks a Reaction Chamber currently running hot off a spent [`Overclock`]
/// charge. Replicated for the same reason [`Thermostat`] is: both chemists
/// need to see a chamber is currently boosted, not just whoever applied it.
#[derive(Component, Clone, Copy, Serialize, Deserialize)]
pub struct Overclocked {
    pub multiplier: f32,
    pub remaining: f32,
}

/// How much [`CHAMBER_RATE`] is multiplied by while [`Overclocked`] is
/// active. `CHAMBER_RATE`'s own doc comment notes that at 0.55 "the whole
/// thing was over in under two seconds and the machine may as well have
/// been a button" — deliberately pushed toward that danger zone, not away
/// from it: faster throughput, less warning before a self-heating batch
/// crosses its own detonation threshold.
const OVERCLOCK_MULTIPLIER: f32 = 2.5;
/// How long one activation lasts before the chamber falls back to its
/// normal rate.
const OVERCLOCK_DURATION_SECONDS: f32 = 20.0;

/// Timed chemistry advances in deterministic tenths of a second.
///
/// [`Units`] stores hundredths. Feeding a rated reaction arbitrary render-frame
/// deltas would round `rate * dt` on every frame, making low-rate recipes run
/// faster at 144 Hz than at 30 Hz. Accumulating wall time and only handing the
/// resolver this fixed quantum makes authored rates independent of rendering.
const CHEMISTRY_QUANTUM_SECS: f32 = 0.1;
const CHEMISTRY_QUANTUM_EPSILON: f32 = 0.000_001;

/// A machine's shared state.
///
/// `in_use_by` exists from the start on purpose: two chemists reaching for the
/// ChemMaster 5000 is the normal case in co-op, not an edge case.
#[derive(Component, Debug, Serialize, Deserialize)]
pub struct Machine {
    pub kind: MachineKind,
    /// Mapped on replication so each client sees the occupying chemist as
    /// their own entity id rather than the server's.
    #[entities]
    pub in_use_by: Option<Entity>,
    #[entities]
    pub(crate) access: access::MachineAccess,
    /// Seconds until the machine's controls recover from an EMP.
    #[serde(default)]
    pub disabled_for: f32,
}

impl Machine {
    pub fn new(kind: MachineKind) -> Self {
        Machine {
            kind,
            in_use_by: None,
            access: default(),
            disabled_for: 0.0,
        }
    }

    pub fn available_to(&self, player: Entity) -> bool {
        self.disabled_for <= 0.0 && self.in_use_by.is_none_or(|current| current == player)
    }
}

fn recover_from_emp(time: Res<Time>, mut machines: Query<&mut Machine>) {
    for mut machine in &mut machines {
        if machine.disabled_for <= 0.0 {
            continue;
        }
        machine.disabled_for = (machine.disabled_for - time.delta_secs()).max(0.0);
        machine.in_use_by = None;
    }
}

/// Counts an active [`Overclocked`] boost down and removes it once spent.
fn tick_overclock(
    mut commands: Commands,
    time: Res<Time>,
    mut chambers: Query<(Entity, &mut Overclocked)>,
) {
    for (entity, mut overclocked) in &mut chambers {
        overclocked.remaining -= time.delta_secs();
        if overclocked.remaining <= 0.0 {
            commands.entity(entity).remove::<Overclocked>();
        }
    }
}

/// Applies a held [`Overclock`] to a Reaction Chamber. An independent reader
/// of `ApplyHeldRequested`, the same message the syringe's own F-key
/// dispatch reads — mirrors `rogue_security::handle_deterrent_use` exactly,
/// needing no change to `body::handle_apply_held` at all.
fn handle_overclock_use(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    chambers: Query<(&Machine, &Transform)>,
    reach: access::MachineReach,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut tools: Query<&mut Overclock>,
) {
    for request in requests.read() {
        if request.spray_payload.is_some() {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(target) = request.target else {
            continue;
        };
        let Ok((machine, transform)) = chambers.get(target) else {
            continue;
        };
        if machine.kind != MachineKind::ReactionChamber
            || !machine.can_handle_from_floor(player)
            || !reach.can_reach(player, machine, transform)
            || incapacitated(player, &bodies, &bloodstreams)
        {
            continue;
        }
        let Some(tool_entity) = item_in_hand(player, request.hand, &inventory) else {
            continue;
        };
        let Ok(mut tool) = tools.get_mut(tool_entity) else {
            continue;
        };
        if tool.charges == 0 {
            continue;
        }
        tool.charges -= 1;
        // Re-applying while already active just refreshes the timer — a flat
        // multiplier needs no stacking math.
        commands.entity(target).insert(Overclocked {
            multiplier: OVERCLOCK_MULTIPLIER,
            remaining: OVERCLOCK_DURATION_SECONDS,
        });
    }
}

/// Spawns a fresh [`Overclock`] tool, full charges, for the caller to post in
/// the mailbox. Only called when none exists anywhere yet — see `shift::
/// apply_npc_requisition`'s `LindqvistOverclock` arm, which tops an existing
/// one up instead of calling this a second time.
pub fn spawn_overclock(commands: &mut Commands) -> Entity {
    commands
        .spawn((
            Overclock {
                charges: OVERCLOCK_CHARGES,
            },
            Transform::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

/// Builds the tool's mesh wherever it appears — the same
/// spawn(authority)/dress(everywhere) split every pickable prop in the lab
/// uses.
fn dress_overclock(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    added: Query<Entity, Added<Overclock>>,
) {
    for entity in &added {
        crate::containers::dress_item_visual(
            &mut commands,
            entity,
            meshes.add(Cuboid::new(0.09, 0.06, 0.16)),
            materials.add(StandardMaterial {
                base_color: Color::srgb(0.85, 0.55, 0.10),
                perceptual_roughness: 0.3,
                metallic: 0.7,
                ..default()
            }),
            "Thermal overclock coil",
        );
    }
}

/// Where a container sits when loaded, as an offset from the machine's origin.
#[derive(Component)]
pub struct ContainerSlot {
    pub offset: Vec3,
}

/// A delivery window's second tray. Static geometry like [`ContainerSlot`],
/// so it is derived locally by `lab::dress_machines` rather than replicated —
/// see that component's own doc comment for why.
#[derive(Component)]
pub struct ContainerSlotB {
    pub offset: Vec3,
}

/// A delivery window's third visible tray position.
#[derive(Component)]
pub struct ContainerSlotC {
    pub offset: Vec3,
}

/// The unit vector out of a machine's working face — the side a chemist stands
/// on to use it.
///
/// Set by `lab::dress_machines` from the same `fit` that decides the casing, so
/// it cannot drift from where the machine actually points. Everything a machine
/// hands back is placed along it: with the direction hardcoded to `+Z`, that
/// only ever pointed into the room for the two machines on the hall's north
/// wall, and the grinder — which faces `-Z` — ejected its beaker through the
/// storeroom wall.
#[derive(Component, Clone, Copy)]
pub struct Facing(pub Vec3);

/// How many items a [`MachineKind::Locker`] holds.
///
/// A limit at all, rather than none, so the contents stay a list a player can
/// read at a glance instead of a scrolling inventory screen — which is the kind
/// of UI this game has deliberately avoided everywhere else.
pub const LOCKER_CAPACITY: usize = 12;

/// Spaces in the grinder's hopper. Produce waits there as real items, stored
/// the way a locker stores them, so a plant loaded by mistake comes back out
/// and its soil residue rides along on the item itself.
pub const HOPPER_CAPACITY: usize = 8;

/// How many bottles a supply intake takes in one donation.
pub const DONATION_BOX_CAPACITY: usize = 4;

/// The bottle's position in an intake tray, including after partial collection.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DonationSlot(pub u8);

/// A supply intake after a donation was sent: the labels of what went in,
/// until its department's staff have collected and judged it. Nothing can be
/// loaded while it is present. Kept in step with the intake by
/// `utility_ai::aid`.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DonationSealed(pub Vec<String>);

/// The department a [`MachineKind::SupplyIntake`] stocks. Authored on the map
/// spot and replicated, so every peer can name the box and draw its panel.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeDepartment(pub crate::orders::Department);

/// What a supply intake is called, on its crosshair label and panel.
pub fn intake_label(department: crate::orders::Department) -> String {
    format!("{} supply intake", department.label())
}

/// A machine's internal reservoir, used by the Packager's vessel.
#[derive(Component, Serialize, Deserialize)]
pub struct Buffer(pub Solution);

/// How much a ChemMaster 5000 gives per press. Persists between visits.
#[derive(Component, Serialize, Deserialize)]
pub struct DispenseAmount(pub Units);

impl Default for DispenseAmount {
    fn default() -> Self {
        DispenseAmount(Units::whole(10))
    }
}

/// The analyzer's most recent separation result.
///
/// Replicated with the machine so both chemists see what it kept and discarded.
/// The same numbers accompany the request as the player's preview.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HplcReport {
    pub source: ReagentId,
    pub product: ReagentId,
    pub input_amount: Units,
    pub product_amount: Units,
    pub waste_amount: Units,
    pub input_purity: f32,
    pub product_purity: f32,
    pub recovered_inverse: bool,
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct DispenseRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub reagent: ReagentId,
}

/// Nudges the pH of the beaker in one slot by [`BUFFER_PH_STEP`]. Every
/// chemistry machine except the HPLC offers it, so a pH-sensitive reaction
/// never needs a round trip to the ChemMaster.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct AdjustPhRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub slot: MachineSlot,
    pub acidic: bool,
}

/// pH moved by one press of an acidic or basic buffer control.
pub const BUFFER_PH_STEP: f32 = 1.0;

/// Fraction of purity every reagent loses per buffer press.
pub const BUFFER_PURITY_COST: f32 = 0.03;

/// Reactions that just took place in a container.
///
/// This is the hook recipe discovery hangs off: the resolver already reports
/// which reactions fired, so learning is a matter of noticing, not of
/// re-deriving anything.
///
/// It carries the side effects too. `ResolveReport` has always reported smoke
/// and explosions and nothing ever read them; routing them through the message
/// every caller of `Container::mutate` already sends means hazards need no
/// parallel plumbing of their own.
#[derive(Message)]
pub struct ReactionsFired {
    /// Cosmetic feedback is independent of discovery and order provenance.
    /// A metered batch still publishes every completion, but chimes once.
    pub chime: bool,
    pub manufacture: Vec<chem_sim::ProductionEvent>,
    pub source: Option<crate::hazards::ReactionOrigin>,
    pub reactions: Vec<chem_sim::ReactionId>,
    /// Where it happened, so a blast lands in the right part of the room.
    pub container: Entity,
    pub effects: Vec<chem_sim::ReactionEffect>,
    /// Distinct reagents present the instant this fired, straight from
    /// `ResolveReport::distinct_reagents` — `knowledge::learn_from_experiments`
    /// is the only reader, and only for deciding whether an experiment was
    /// focused enough to actually teach something. `0` for the analyzer's own
    /// path (below), which never runs the resolver and has nothing to be
    /// "crowded": identifying a sample already in hand is a deliberate,
    /// single-purpose check, not a shotgun mix, so it is always credited.
    pub distinct_reagents: usize,
}

impl ReactionsFired {
    /// Builds a report for `container`, or `None` if nothing worth announcing
    /// happened. Keeps the "did anything happen?" test in one place now that
    /// there are two ways for the answer to be yes.
    pub(crate) fn from_report(container: Entity, report: &chem_sim::ResolveReport) -> Option<Self> {
        if !report.reacted() && report.effects.is_empty() && report.production.is_empty() {
            return None;
        }
        Some(ReactionsFired {
            chime: true,
            manufacture: report.production.clone(),
            source: None,
            reactions: report.fired_reactions(),
            container,
            effects: report.effects.clone(),
            distinct_reagents: report.distinct_reagents,
        })
    }
}

#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct EjectRequested {
    pub visit: u64,
    #[entities]
    pub machine: Entity,
    #[entities]
    pub item: Entity,
    pub slot: MachineSlot,
}

/// Put the vessel in one of the chemist's hands or pack cells into a machine
/// tray from inside the open panel. A tray that is already full swaps: its
/// vessel takes the place the new one came from. Nothing to close or re-aim.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct LoadRequested {
    pub visit: u64,
    #[entities]
    pub machine: Entity,
    #[entities]
    pub item: Entity,
    pub slot: MachineSlot,
    pub from: CarrySlot,
}

#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct EmptyRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub slot: MachineSlot,
}

/// Take one named item back out of a locker.
///
/// Names the item as well as the locker, unlike [`EjectRequested`], because a
/// locker holds many things and the panel row the player clicked is the only
/// thing that knows which one they meant. Both ids are mapped on the way over;
/// the server checks they belong together rather than acting on either alone.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct TakeRequested {
    pub visit: u64,
    #[entities]
    pub machine: Entity,
    #[entities]
    pub item: Entity,
}

/// Which of a machine's container slots a request means.
///
/// Most machines use `A`; delivery windows use all three tray positions. Naming the slot prevents an action
/// from silently targeting whichever container happens to be found first.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum MachineSlot {
    #[default]
    A,
    B,
    C,
}

/// **Right click** — use the active hand's item on the other hand's item.
///
/// Carries no operands at all: the authority reads both hands off the actor it
/// resolved from `client_id`, so there is nothing here a client could edit to
/// reach into someone else's hands.
///
/// What the pair means is decided server-side, exactly as
/// [`ApplyHeldRequested`](crate::body::ApplyHeldRequested) decides what a
/// crosshair target means. A syringe on a container draws; two beakers whose
/// contents make an agitated recipe start one in your hands.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct CombineHandsRequested;

#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct PackageRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub kind: ContainerKind,
    pub label: Option<String>,
    /// How much of the vessel to pour in; `None` fills the form. Clamped to
    /// its capacity, and a request for nothing is refused.
    pub amount: Option<Units>,
    pub nonce: u64,
}

/// Pour the packager's loaded beaker into its vessel, or the vessel back.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct PackagerPourRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub into_vessel: bool,
}

/// Run the loaded sample through the analyzer and work out how it was made.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct AnalyzeRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
}

/// Separate and refine one named portion in the analyzer's HPLC mode.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct PurifyRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    #[entities]
    pub item: Entity,
    pub forecast: HplcReport,
}

/// Break produce down into the loaded beaker.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct GrindRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    /// One item of this kind and quality, or `None` for everything in the
    /// hopper that fits.
    pub only: Option<Produce>,
}

/// Dial the chamber to a temperature.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct SetTargetTemperature {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    /// `Kelvin` is a newtype over `f32` and needs no special wire encoding.
    /// The `deserialize_any` problem that `Units` has is specific to "is `15`
    /// an integer or a float", which a float does not have.
    pub target: Kelvin,
}

/// Switch the chamber on or off.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct SetHeaterPower {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub on: bool,
}

/// Choose a ChemMaster 5000's [`DispenseAmount`]. A message like every other
/// control: a remote client writing the replicated component locally changed
/// only its own copy, and the server went on dispensing the old amount.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct SetDispenseAmount {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub amount: Units,
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

/// Finds the container loaded into `machine`, if any.
pub fn slotted_container(machine: Entity, slotted: &Query<(Entity, &InSlot)>) -> Option<Entity> {
    slotted
        .iter()
        .find(|(_, slot)| slot.0 == machine)
        .map(|(entity, _)| entity)
}

/// The same, for a delivery window's second tray position.
pub fn slotted_container_b(machine: Entity, slotted: &Query<(Entity, &InSlotB)>) -> Option<Entity> {
    slotted
        .iter()
        .find(|(_, slot)| slot.0 == machine)
        .map(|(entity, _)| entity)
}

/// The same, for a delivery window's third tray position.
pub fn slotted_container_c(machine: Entity, slotted: &Query<(Entity, &InSlotC)>) -> Option<Entity> {
    slotted
        .iter()
        .find(|(_, slot)| slot.0 == machine)
        .map(|(entity, _)| entity)
}

pub(crate) fn slotted_machine(
    (a, b, c): (Option<&InSlot>, Option<&InSlotB>, Option<&InSlotC>),
) -> Option<Entity> {
    a.map(|slot| slot.0)
        .or_else(|| b.map(|slot| slot.0))
        .or_else(|| c.map(|slot| slot.0))
}

/// World actions aimed at docked glassware obey the same station boundary as
/// the panel's buttons. Loose items continue to use the ordinary hand rules.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DockedVesselAccess<'w, 's> {
    slots: Query<
        'w,
        's,
        (
            Option<&'static InSlot>,
            Option<&'static InSlotB>,
            Option<&'static InSlotC>,
        ),
    >,
    machines: Query<'w, 's, &'static Machine>,
}

impl DockedVesselAccess<'_, '_> {
    pub(crate) fn station_of(&self, item: Entity) -> Option<Entity> {
        self.slots.get(item).ok().and_then(slotted_machine)
    }

    pub(crate) fn allows(&self, actor: Entity, item: Entity) -> bool {
        self.station_of(item).is_none_or(|machine| {
            self.machines
                .get(machine)
                .is_ok_and(|machine| machine.can_handle_from_floor(actor))
        })
    }
}

/// Using a free machine with a beaker in hand loads it; an empty-handed
/// interaction opens its panel. Using an occupied machine opens a visit.
///
/// Produce follows the same rule but only at the grinder. Loading keys off
/// *what* is in hand rather than merely that something is, because a plant
/// dropped into the ChemMaster 5000's beaker slot would sit there doing nothing with
/// no way to tell the player why.
type MachineSockets<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Machine,
        Option<&'static ContainerSlot>,
        Option<&'static ContainerSlotB>,
        Option<&'static ContainerSlotC>,
        &'static Transform,
        Has<DonationSealed>,
    ),
>;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn handle_machine_interact(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    mut machines: MachineSockets,
    mut modes: Query<(&mut InteractionMode, Has<crate::player::LocalPlayer>)>,
    chemists: Query<(Entity, &Chemist)>,
    active: Query<&ActiveHand>,
    inventory: Query<(Entity, &InventorySlot)>,
    carried: Query<(Option<&Produce>, Option<&Container>)>,
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    slotted_c: Query<(Entity, &InSlotC)>,
    (stored, donation_positions): (Query<(Entity, &Stored)>, Query<&DonationSlot>),
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    (mut opened, mut sounds, reach, parts, mut visit_ids): (
        MessageWriter<ToClients<MachineOpened>>,
        Option<ResMut<Messages<EmitWorldSfx>>>,
        access::MachineReach,
        StackParts,
        ResMut<access::MachineVisitIds>,
    ),
) {
    let mut reserved_slots = HashSet::new();
    // Stores are deferred, so two this frame would both see the same free room.
    let mut stored_now: std::collections::HashMap<Entity, Vec<Option<StackKey>>> = default();
    let mut staged_items = HashSet::new();
    for request in requests.read() {
        // The sender's identity comes from the connection, never from the
        // message. A client that could name its own player entity could act as
        // the other chemist.
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        // A collapsed or chemically incapacitated chemist cannot work a
        // machine. Checked before anything is claimed or loaded so forged
        // input cannot operate the lab while its owner is unconscious.
        if incapacitated(player, &bodies, &bloodstreams) {
            continue;
        }
        if modes
            .get(player)
            .is_ok_and(|(mode, _)| mode.claimed_machine().is_some())
            || machines
                .iter()
                .any(|(machine, ..)| machine.access.visit(player).is_some())
        {
            continue;
        }
        let Ok((mut machine, slot, slot_b, slot_c, transform, sealed)) =
            machines.get_mut(request.target)
        else {
            continue;
        };
        if machine.kind == MachineKind::GlasswareRack {
            continue;
        }
        if !reach.can_reach(player, &machine, transform) {
            continue;
        }

        // At an occupied or offline machine, Interact opens its panel without
        // turning whatever the visitor is holding into a quick-load action.
        let carrying = machine
            .available_to(player)
            .then(|| active_hand_item(player, &active, &inventory))
            .flatten();

        // A locker takes whatever is in hand and asks nothing about it. That
        // is deliberately unlike the branch below, which keys off *what* the
        // player is carrying: storage is the one thing in the lab that should
        // keep working for items that do not exist yet. A supply intake is a
        // small locker for glassware that shuts once its contents are sent,
        // and the grinder's hopper a small locker for produce.
        let capacity = match machine.kind {
            MachineKind::Locker => Some(LOCKER_CAPACITY),
            MachineKind::SupplyIntake if !sealed => Some(DONATION_BOX_CAPACITY),
            MachineKind::Grinder => Some(HOPPER_CAPACITY),
            _ => None,
        };
        if let Some(capacity) = capacity {
            if let Some(item) = carrying.filter(|item| {
                !staged_items.contains(item)
                    && match machine.kind {
                        MachineKind::Locker => true,
                        MachineKind::Grinder => carried
                            .get(*item)
                            .is_ok_and(|(produce, _)| produce.is_some()),
                        _ => carried
                            .get(*item)
                            .is_ok_and(|(_, vessel)| vessel.is_some()),
                    }
            }) {
                let pending = stored_now.entry(request.target).or_default();
                let key = stack_key_of(&parts, item);
                let inside = stored
                    .iter()
                    .filter(|(_, shut_in)| shut_in.0 == request.target)
                    .map(|(inside, _)| inside);
                let donation_slot = (machine.kind == MachineKind::SupplyIntake)
                    .then(|| donation_slots(request.target, &stored, &donation_positions))
                    .and_then(|tray| {
                        tray.iter()
                            .enumerate()
                            .filter(|(_, item)| item.is_none())
                            .nth(pending.len())
                            .map(|(index, _)| DonationSlot(index as u8))
                    });
                // The donation box has fixed positions; everything else stacks.
                let room = if machine.kind != MachineKind::SupplyIntake {
                    spaces(
                        inside
                            .map(|inside| stack_key_of(&parts, inside))
                            .chain(pending.iter().copied())
                            .chain([key]),
                    ) <= capacity
                } else {
                    donation_slot.is_some()
                };
                if room {
                    pending.push(key);
                    staged_items.insert(item);
                    let mut bottle = stow(&mut commands, item, request.target, transform);
                    if let Some(slot) = donation_slot {
                        bottle.insert(slot);
                    }
                    if let Some(kind) = carried
                        .get(item)
                        .ok()
                        .and_then(|(_, vessel)| vessel.map(|vessel| vessel.kind))
                    {
                        container_moved(
                            &mut commands,
                            request.target,
                            player,
                            kind,
                            ContainerMove::Loaded,
                        );
                    }
                    emit_world_sfx(&mut sounds, Sfx::BackpackStore, transform.translation);
                    continue;
                }
                // Full. Falls through to open the panel, which says so — a
                // locker that silently refused would read as a dead keypress.
            }
        }

        // Only a vessel goes in a vessel slot. A wrench, a coil or a report
        // in hand falls through to opening the panel instead.
        let loading = carrying.filter(|item| {
            carried
                .get(*item)
                .is_ok_and(|(_, vessel)| vessel.is_some())
        });

        // Reserve immediately as the command buffer is deferred: simultaneous
        // interactions must see A, B, then C rather than all choosing A.
        let free_slot = match (slot, slot_b, slot_c) {
            (Some(slot), _, _)
                if slotted_container(request.target, &slotted).is_none()
                    && !reserved_slots.contains(&(request.target, MachineSlot::A)) =>
            {
                Some((slot.offset, MachineSlot::A))
            }
            (_, Some(slot_b), _)
                if machine.kind != MachineKind::Packager
                    && slotted_container_b(request.target, &slotted_b).is_none()
                    && !reserved_slots.contains(&(request.target, MachineSlot::B)) =>
            {
                Some((slot_b.offset, MachineSlot::B))
            }
            (_, _, Some(slot_c))
                if machine.kind != MachineKind::Packager
                    && slotted_container_c(request.target, &slotted_c).is_none()
                    && !reserved_slots.contains(&(request.target, MachineSlot::C)) =>
            {
                Some((slot_c.offset, MachineSlot::C))
            }
            _ => None,
        };

        match (loading, free_slot) {
            (Some(container), Some((offset, slot))) => {
                let vessel = carried.get(container).ok().and_then(|(_, vessel)| vessel);
                let offset = adjusted_input_offset(machine.kind, offset, vessel);
                reserved_slots.insert((request.target, slot));
                let mut item = commands.entity(container);
                item.remove::<HeldBy>()
                    .remove::<InventorySlot>()
                    .remove::<ChildOf>()
                    .insert(Transform::from_translation(transform.translation + offset));
                match slot {
                    MachineSlot::A => item.insert(InSlot(request.target)),
                    MachineSlot::B => item.insert(InSlotB(request.target)),
                    MachineSlot::C => item.insert(InSlotC(request.target)),
                };
                let glass = carried.get(container).is_ok_and(|(_, vessel)| {
                    vessel.is_some_and(|vessel| {
                        matches!(
                            vessel.kind,
                            ContainerKind::Beaker
                                | ContainerKind::LargeBeaker
                                | ContainerKind::Bottle
                        )
                    })
                });
                if let Some(vessel) = vessel {
                    container_moved(
                        &mut commands,
                        request.target,
                        player,
                        vessel.kind,
                        ContainerMove::Loaded,
                    );
                }
                emit_world_sfx(
                    &mut sounds,
                    if glass {
                        Sfx::BeakerPlace
                    } else {
                        Sfx::BackpackStore
                    },
                    transform.translation + offset,
                );
                crate::stagecraft::action(
                    &mut commands,
                    crate::stagecraft::ActionCue {
                        actor: player,
                        item: None,
                        kind: crate::stagecraft::ActionKind::Apply,
                        target: transform.translation + offset,
                    },
                );
            }
            _ => {
                if !machine.kind.has_shared_panel() && !machine.available_to(player) {
                    continue;
                }
                let visit = machine
                    .kind
                    .has_shared_panel()
                    .then(|| machine.open_visit(player, &mut visit_ids));
                if let Ok((mut mode, local)) = modes.get_mut(player) {
                    if !local {
                        *mode = InteractionMode::UsingMachine(request.target);
                    }
                }
                opened.write(ToClients {
                    targets: SendTargets::Single(request.client_id),
                    message: MachineOpened {
                        machine: request.target,
                        visit,
                    },
                });
            }
        }
    }
}

fn handle_thermostat_controls(
    mut targets: MessageReader<FromClient<SetTargetTemperature>>,
    mut power: MessageReader<FromClient<SetHeaterPower>>,
    mut thermostats: Query<&mut Thermostat>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
) {
    for request in targets.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::ReactionChamber],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        if let Ok(mut thermostat) = thermostats.get_mut(request.machine) {
            // The panel's slider already clamps to this range, but a request
            // is trusted input from the network — the server has to hold the
            // same line rather than merely suggesting it.
            thermostat.target = Kelvin(request.target.0.clamp(TEMPERATURE_MIN, TEMPERATURE_MAX));
        }
    }
    for request in power.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::ReactionChamber],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        if let Ok(mut thermostat) = thermostats.get_mut(request.machine) {
            thermostat.powered = request.on;
        }
    }
}

/// Matches `ui::panel_temperature`'s own rounding, so replication wakes up
/// exactly as often as the panel readout can actually show — no coarser
/// (which would visibly lag the display) and no finer (which would just be
/// wire traffic for a digit nobody sees change).
fn temperature_bucket(kelvin: Kelvin) -> i32 {
    (kelvin.0 / 5.0).round() as i32
}

/// Drives a loaded container toward its chamber's target temperature.
///
/// Nothing here knows what a recipe is. Every change goes through
/// [`Container::mutate`], which resolves — and `Reaction::max_scale` has always
/// checked `min_temp`/`max_temp`. So crossing a threshold *is* the trigger, and
/// temperature-gating a recipe costs no gating code at all.
/// Picks a chamber's current heating rate — boosted while [`Overclocked`] is
/// active, [`CHAMBER_RATE`] otherwise. A small pure function rather than
/// inlined, so the boost math is directly testable without spinning up a
/// chamber.
fn effective_chamber_rate(overclocked: Option<&Overclocked>) -> f32 {
    overclocked.map_or(CHAMBER_RATE, |boost| CHAMBER_RATE * boost.multiplier)
}

fn apply_thermostats(
    time: Res<Time>,
    db: Res<ChemDb>,
    mut fired: MessageWriter<ReactionsFired>,
    chambers: Query<(Entity, &Thermostat, &Machine)>,
    overclocked: Query<&Overclocked>,
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<&mut Container>,
) {
    let dt = time.delta_secs();
    for (machine, thermostat, state) in &chambers {
        if !thermostat.powered || state.disabled_for > 0.0 {
            continue;
        }
        let Some(target) = slotted_container(machine, &slotted) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(target) else {
            continue;
        };

        let current = container.solution.temperature;
        let rate = effective_chamber_rate(overclocked.get(machine).ok());
        let next = approach(current, thermostat.target, rate, dt);
        // Settled. Going through `mutate` anyway would re-resolve and mark the
        // component changed every frame, which wakes the panel and replication
        // for nothing.
        if next == current {
            continue;
        }

        // `mutate` still runs at full precision every frame, so a reaction
        // threshold is crossed on the exact frame it happens — only whether
        // the *component* gets marked changed (and so re-replicated) is
        // throttled, down to the same 5K bucket the panel already rounds to.
        let bucket_before = temperature_bucket(current);
        let quiet = container.bypass_change_detection();
        let (_, report) = quiet.mutate(&db, |solution| solution.temperature = next);
        let reacted = report.reacted() || !report.effects.is_empty();
        if let Some(message) = ReactionsFired::from_report(target, &report) {
            fired.write(message);
        }
        if reacted || temperature_bucket(next) != bucket_before {
            container.set_changed();
        }
    }
}

/// Everything not in a powered chamber drifts back to room temperature.
///
/// Without this a beaker heated once stays hot for the rest of the shift, and
/// the chamber becomes a one-time switch rather than something you have to
/// work against.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cool_to_ambient(
    time: Res<Time>,
    db: Res<ChemDb>,
    mut fired: MessageWriter<ReactionsFired>,
    heating: Query<(Entity, &Thermostat)>,
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<(Entity, &mut Container), Without<crate::bench::InBench>>,
    mut buffers: Query<(Entity, &mut Buffer)>,
) {
    let dt = time.delta_secs();
    // Whatever a powered chamber is actively holding is exempt.
    let held_hot: Vec<Entity> = heating
        .iter()
        .filter(|(_, thermostat)| thermostat.powered)
        .filter_map(|(machine, _)| slotted_container(machine, &slotted))
        .collect();

    for (entity, mut container) in &mut containers {
        if held_hot.contains(&entity) || container.solution.is_empty() {
            continue;
        }
        let current = container.solution.temperature;
        let next = approach(current, chem_sim::Kelvin::AMBIENT, AMBIENT_RATE, dt);
        if next == current {
            continue;
        }

        // Same reasoning as `apply_thermostats`: this runs for every
        // not-yet-ambient container in the lab, so an idle beaker slowly
        // cooling on a shelf would otherwise wake replication every frame
        // for a value the panel doesn't render any finer than 5K anyway.
        let bucket_before = temperature_bucket(current);
        let quiet = container.bypass_change_detection();
        let (_, report) = quiet.mutate(&db, |solution| solution.temperature = next);
        let reacted = report.reacted() || !report.effects.is_empty();
        if let Some(message) = ReactionsFired::from_report(entity, &report) {
            fired.write(message);
        }
        if reacted || temperature_bucket(next) != bucket_before {
            container.set_changed();
        }
    }
    for (_, mut buffer) in &mut buffers {
        if buffer.0.is_empty() {
            continue;
        }
        let before = buffer.0.temperature;
        let next = approach(before, Kelvin::AMBIENT, AMBIENT_RATE, dt);
        if next != before {
            buffer.bypass_change_detection().0.temperature = next;
            if (before.0 * 10.0) as i32 != (next.0 * 10.0) as i32 {
                buffer.set_changed();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Reactions that take time
// ---------------------------------------------------------------------------

/// An agitation run started by pouring one held beaker into the other.
///
/// Unlike [`Reacting`], this is replicated. An agitated recipe cannot be
/// inferred from the combined solution alone: the [`ReactionActivation`] is
/// the proof that its sides were in separate beakers immediately before the
/// transfer. Keeping that proof on the chemist also gives every client a
/// stable source for the progress and remaining-time readout.
#[derive(Component, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub struct AgitationRun {
    #[entities]
    pub destination: Entity,
    pub activation: ReactionActivation,
    pub elapsed_secs: f32,
    pub expected_secs: f32,
    /// Unprocessed wall time. Replicated with the run so authority migration
    /// or a joining observer sees one coherent clock state.
    pub chemistry_accumulator_secs: f32,
    /// Authority-side report aggregation. These fields cross the wire with the
    /// component because a joining client needs one coherent serialisable
    /// state, but only [`tick_reactions`] reads or writes them.
    reactions: Vec<chem_sim::ReactionId>,
    effects: Vec<chem_sim::ReactionEffect>,
    distinct_reagents: usize,
}

/// A batch part-way through, and what it has done so far.
///
/// Only reactions that name a `rate` in `chem.reactions.ron` can produce one:
/// everything else still completes inside the `Container::mutate` that started
/// it, and never touches this at all.
///
/// It exists to answer two questions that a per-frame report cannot:
///
/// 1. **What was in the beaker when this started?** `distinct_reagents` is how
///    `knowledge::learn_from_experiments` tells a focused experiment from a
///    shotgun dump, and the resolver eats intermediates as it goes — so read
///    mid-run it flatters a dump that would have been rejected on frame one.
/// 2. **Has it already been announced?** A four-second reaction is sixty
///    frames, and sixty `ReactionsFired` means sixty smoke clouds and sixty
///    "too much going on in that beaker" lines.
///
/// Deliberately **not** replicated, and deliberately not what anything asks
/// "is this batch finished?". That question is answered by
/// `chem_sim::is_reacting` from the solution and the chemistry — both of which
/// a guest already has — so the panel and the delivery window get the same
/// answer on both ends without a component that changes every frame of every
/// batch going on the wire. This is purely the authority's bookkeeping.
#[derive(Component)]
pub struct Reacting {
    /// Distinct reagents present on the frame the run began.
    distinct_reagents: usize,
    /// Every reaction that has fired during this run, in order of first firing.
    reactions: Vec<chem_sim::ReactionId>,
    /// Side effects accumulated across the run, emitted once at the end.
    ///
    /// Held back rather than emitted per step because `Smoke` and `Explosion`
    /// do not scale with how much reacted — they are "this happened" flags —
    /// so a stepped reaction would vent a full cloud every frame it ran.
    effects: Vec<chem_sim::ReactionEffect>,
    /// Same fixed-step clock as [`AgitationRun`]. Ambient timed recipes use the
    /// identical path so adding one later cannot reintroduce frame-rate drift.
    chemistry_accumulator_secs: f32,
}

/// Advances every beaker in the lab by one frame of chemistry.
///
/// Does nothing at all for the instant recipes, which are already finished by
/// the time this sees them. What it is for is the rated ones: a batch that
/// takes real seconds is a batch you can stand and watch, pull out of the
/// chamber halfway, or be interrupted during — which is a verb this game did
/// not have when every recipe was one click.
///
/// Ordinary chamber contents stay separated. A chamber only enters the timed
/// chemistry path after an explicitly validated agitation request.
fn accumulate_reaction_report(
    reactions: &mut Vec<chem_sim::ReactionId>,
    effects: &mut Vec<chem_sim::ReactionEffect>,
    report: chem_sim::ResolveReport,
) -> bool {
    let changed = report.reacted() || !report.effects.is_empty();
    for reaction in report.fired_reactions() {
        if !reactions.contains(&reaction) {
            reactions.push(reaction);
        }
    }
    effects.extend(report.effects);
    changed
}

fn dispatch_material_report(
    entity: Entity,
    report: &mut chem_sim::ResolveReport,
    fired: &mut MessageWriter<ReactionsFired>,
) -> bool {
    let material = report.take_material_report();
    if let Some(message) = ReactionsFired::from_report(entity, &material) {
        fired.write(message);
        return true;
    }
    false
}

fn step_agitation(
    solution: &mut Solution,
    state: &mut AgitationRun,
    dt: f32,
    db: &ChemDb,
    fired: &mut MessageWriter<ReactionsFired>,
) -> (bool, bool) {
    state.elapsed_secs += dt;
    state.chemistry_accumulator_secs += dt;
    let mut finished = solution.is_empty();
    let mut changed = false;
    while !finished
        && state.chemistry_accumulator_secs + CHEMISTRY_QUANTUM_EPSILON >= CHEMISTRY_QUANTUM_SECS
    {
        state.chemistry_accumulator_secs =
            (state.chemistry_accumulator_secs - CHEMISTRY_QUANTUM_SECS).max(0.0);
        let mut report = chem_sim::resolve_step_with_activation(
            solution,
            &db.reactions,
            CHEMISTRY_QUANTUM_SECS,
            &state.activation,
        );
        changed |= dispatch_material_report(state.destination, &mut report, fired);
        changed |= accumulate_reaction_report(&mut state.reactions, &mut state.effects, report);
        finished =
            !chem_sim::is_reacting_with_activation(solution, &db.reactions, &state.activation);
    }
    (changed, finished)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_reactions(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    mut fired: MessageWriter<ReactionsFired>,
    mut agitations: Query<(Entity, &mut AgitationRun)>,
    mut containers: Query<(
        Entity,
        &mut Container,
        Option<&mut Reacting>,
        Option<&crate::bench::BenchAgitation>,
    )>,
    bench_items: Query<(), With<crate::bench::InBench>>,
    mut buffers: Query<(Entity, &mut Buffer)>,
    mut buffer_clocks: Local<std::collections::HashMap<Entity, f32>>,
) {
    let dt = time.delta_secs().min(2.0);
    if dt <= 0.0 {
        return;
    }

    // Agitated destinations use the provenance-aware resolver and must not be
    // stepped again by the ambient pass below. The token is retained for the
    // whole run; recreating it from the combined liquid would make ordinary
    // pouring an unintended shortcut.
    let mut agitated_destinations = Vec::new();
    for (machine, mut run) in &mut agitations {
        let destination = run.destination;
        agitated_destinations.push(destination);
        let displayed_tenths_before = (run.elapsed_secs * 10.0).floor() as i32;
        let result = containers
            .get_mut(destination)
            .ok()
            .map(|(_, mut container, _, _)| {
                let result = step_agitation(
                    &mut container.bypass_change_detection().solution,
                    run.bypass_change_detection(),
                    dt,
                    &db,
                    &mut fired,
                );
                if result.0 {
                    container.set_changed();
                }
                result
            });
        let Some((changed, finished)) = result else {
            commands.entity(machine).remove::<AgitationRun>();
            continue;
        };
        // Wake replication only when something a client can actually see
        // moved: a reaction fired/finished, or the displayed tenths-of-a-
        // second advanced.
        if changed || finished {
            run.set_changed();
        } else {
            let displayed_tenths_after = (run.elapsed_secs * 10.0).floor() as i32;
            if displayed_tenths_after != displayed_tenths_before {
                run.set_changed();
            }
        }
        if finished {
            if !run.reactions.is_empty() || !run.effects.is_empty() {
                fired.write(ReactionsFired {
                    chime: true,
                    manufacture: Vec::new(),
                    source: None,
                    reactions: std::mem::take(&mut run.reactions),
                    container: destination,
                    effects: std::mem::take(&mut run.effects),
                    distinct_reagents: run.distinct_reagents,
                });
            }
            commands.entity(machine).remove::<AgitationRun>();
        }
    }

    for (entity, mut container, run, activation) in &mut containers {
        if agitated_destinations.contains(&entity) || bench_items.contains(entity) {
            continue;
        }
        let active_preparation =
            activation.filter(|a| db.reactions.activation_pending(&container.solution, &a.0));
        if activation.is_some() && active_preparation.is_none() {
            commands
                .entity(entity)
                .remove::<crate::bench::BenchAgitation>();
        }
        let activation = active_preparation;
        let Some(mut run) = run else {
            if container.solution.is_empty() {
                continue;
            }

            // Pick up any instant chemistry first without advancing a rated
            // recipe. A raw solution can reach this system in tests/tools;
            // normal gameplay mutations already perform the same zero-step.
            let solution = &mut container.bypass_change_detection().solution;
            let mut report = resolve_prepared(solution, &db.reactions, 0.0, activation);
            let material_changed = dispatch_material_report(entity, &mut report, &mut fired);
            let distinct_reagents = report.distinct_reagents;
            let mut reactions = Vec::new();
            let mut effects = Vec::new();
            let mut changed =
                material_changed | accumulate_reaction_report(&mut reactions, &mut effects, report);
            let mut accumulator = dt;
            let mut still_reacting = prepared_is_reacting(solution, &db.reactions, activation);

            while still_reacting
                && accumulator + CHEMISTRY_QUANTUM_EPSILON >= CHEMISTRY_QUANTUM_SECS
            {
                accumulator = (accumulator - CHEMISTRY_QUANTUM_SECS).max(0.0);
                let mut report =
                    resolve_prepared(solution, &db.reactions, CHEMISTRY_QUANTUM_SECS, activation);
                changed |= dispatch_material_report(entity, &mut report, &mut fired);
                changed |= accumulate_reaction_report(&mut reactions, &mut effects, report);
                still_reacting = prepared_is_reacting(solution, &db.reactions, activation);
            }

            if activation.is_some_and(|a| !db.reactions.activation_pending(solution, &a.0)) {
                commands
                    .entity(entity)
                    .remove::<crate::bench::BenchAgitation>();
            }
            if changed {
                container.set_changed();
            }
            if still_reacting {
                commands.entity(entity).insert(Reacting {
                    distinct_reagents,
                    reactions,
                    effects,
                    chemistry_accumulator_secs: accumulator,
                });
            } else if !reactions.is_empty() || !effects.is_empty() {
                fired.write(ReactionsFired {
                    chime: true,
                    manufacture: Vec::new(),
                    source: None,
                    reactions,
                    container: entity,
                    effects,
                    distinct_reagents,
                });
            }
            continue;
        };

        // An empty beaker cannot react, but the interrupted run must still be
        // closed now rather than attaching its report to whatever is poured in
        // next.
        if container.solution.is_empty() {
            if !run.reactions.is_empty() || !run.effects.is_empty() {
                fired.write(ReactionsFired {
                    chime: true,
                    manufacture: Vec::new(),
                    source: None,
                    reactions: std::mem::take(&mut run.reactions),
                    container: entity,
                    effects: std::mem::take(&mut run.effects),
                    distinct_reagents: run.distinct_reagents,
                });
            }
            commands.entity(entity).remove::<Reacting>();
            continue;
        }

        run.chemistry_accumulator_secs += dt;
        let solution = &mut container.bypass_change_detection().solution;
        let mut still_reacting = prepared_is_reacting(solution, &db.reactions, activation);
        let mut changed = false;
        while still_reacting
            && run.chemistry_accumulator_secs + CHEMISTRY_QUANTUM_EPSILON >= CHEMISTRY_QUANTUM_SECS
        {
            run.chemistry_accumulator_secs =
                (run.chemistry_accumulator_secs - CHEMISTRY_QUANTUM_SECS).max(0.0);
            let mut report =
                resolve_prepared(solution, &db.reactions, CHEMISTRY_QUANTUM_SECS, activation);
            changed |= dispatch_material_report(entity, &mut report, &mut fired);
            let state: &mut Reacting = &mut run;
            changed |= accumulate_reaction_report(&mut state.reactions, &mut state.effects, report);
            still_reacting = prepared_is_reacting(solution, &db.reactions, activation);
        }
        if activation.is_some_and(|a| !db.reactions.activation_pending(solution, &a.0)) {
            commands
                .entity(entity)
                .remove::<crate::bench::BenchAgitation>();
        }
        if changed {
            container.set_changed();
        }
        if still_reacting {
            continue;
        }

        if !run.reactions.is_empty() || !run.effects.is_empty() {
            fired.write(ReactionsFired {
                chime: true,
                manufacture: Vec::new(),
                source: None,
                reactions: std::mem::take(&mut run.reactions),
                container: entity,
                effects: std::mem::take(&mut run.effects),
                distinct_reagents: run.distinct_reagents,
            });
        }
        commands.entity(entity).remove::<Reacting>();
    }
    step_idle_buffers(
        dt,
        &db,
        &agitated_destinations,
        &mut buffers,
        &mut buffer_clocks,
        &mut fired,
    );
}

/// Internal reservoirs are mixtures too, including while nobody operates the machine.
fn step_idle_buffers(
    dt: f32,
    db: &ChemDb,
    agitated: &[Entity],
    buffers: &mut Query<(Entity, &mut Buffer)>,
    clocks: &mut std::collections::HashMap<Entity, f32>,
    fired: &mut MessageWriter<ReactionsFired>,
) {
    clocks.retain(|entity, _| buffers.contains(*entity));
    for (entity, mut buffer) in buffers.iter_mut() {
        if agitated.contains(&entity) || buffer.0.is_empty() {
            clocks.remove(&entity);
            continue;
        }
        let clock = clocks.entry(entity).or_default();
        *clock = (*clock + dt).min(2.0);
        let steps =
            ((*clock + CHEMISTRY_QUANTUM_EPSILON) / CHEMISTRY_QUANTUM_SECS).floor() as usize;
        *clock = (*clock - steps as f32 * CHEMISTRY_QUANTUM_SECS).max(0.0);
        let mut changed = false;
        for step in 0..=steps {
            let report = chem_sim::resolve_step(
                &mut buffer.bypass_change_detection().0,
                &db.reactions,
                if step == 0 {
                    0.0
                } else {
                    CHEMISTRY_QUANTUM_SECS
                },
            );
            changed |= report.reacted();
            if let Some(message) = ReactionsFired::from_report(entity, &report) {
                fired.write(message);
            }
        }
        if changed {
            buffer.set_changed();
        }
    }
}

/// Resolves a connection to the chemist it drives.
pub fn chemist_entity(chemists: &Query<(Entity, &Chemist)>, client: ClientId) -> Option<Entity> {
    chemists
        .iter()
        .find(|(_, chemist)| chemist.client == client)
        .map(|(entity, _)| entity)
}

/// Resolves and authorizes one machine control request.
///
/// The connection supplies identity; the message supplies only intent. Every
/// action handler calls this before mutation so delayed or forged requests
/// cannot operate a machine after its claim moved to another player, cannot
/// use the wrong machine kind, and cannot act while incapacitated.
pub(crate) fn authorized_machine_actor(
    client: ClientId,
    turn: u64,
    machine: Option<&Machine>,
    allowed: &[MachineKind],
    chemists: &Query<(Entity, &Chemist)>,
    bodies: &Query<&crate::body::Body>,
    bloodstreams: &Query<&crate::body::Bloodstream>,
) -> Option<Entity> {
    // Functional unit tests historically send trusted authority messages
    // without constructing the player/claim fixture. Release builds have no
    // bypass; peer-boundary tests use a real ClientId and exercise this path.
    #[cfg(test)]
    if client == ClientId::Server {
        return chemist_entity(chemists, client).or(Some(Entity::PLACEHOLDER));
    }

    let player = chemist_entity(chemists, client)?;
    let machine = machine?;
    (allowed.contains(&machine.kind)
        && machine.operator_turn(player) == Some(turn)
        && !incapacitated(player, bodies, bloodstreams))
    .then_some(player)
}

fn authorized_container_actor(
    client: ClientId,
    visit: u64,
    machine: Option<&Machine>,
    allowed: &[MachineKind],
    chemists: &Query<(Entity, &Chemist)>,
    bodies: &Query<&crate::body::Body>,
    bloodstreams: &Query<&crate::body::Bloodstream>,
) -> Option<Entity> {
    #[cfg(test)]
    if visit == 0 {
        return authorized_machine_actor(
            client,
            0,
            machine,
            allowed,
            chemists,
            bodies,
            bloodstreams,
        );
    }

    let player = chemist_entity(chemists, client)?;
    let machine = machine?;
    (allowed.contains(&machine.kind)
        && machine.disabled_for <= 0.0
        && machine.access.visit(player) == Some(visit)
        && !incapacitated(player, bodies, bloodstreams))
    .then_some(player)
}

pub(crate) fn incapacitated(
    player: Entity,
    bodies: &Query<&crate::body::Body>,
    bloodstreams: &Query<&crate::body::Bloodstream>,
) -> bool {
    bodies.get(player).is_ok_and(|body| body.0.collapsed)
        || bloodstreams
            .get(player)
            .is_ok_and(|blood| blood.0.incapacitated())
}

pub(crate) fn portable_container(container: &Container) -> bool {
    container.kind != ContainerKind::StockTank
}

fn handle_dispense(
    mut commands: Commands,
    db: Res<ChemDb>,
    knowledge: Res<Knowledge>,
    mut requests: MessageReader<FromClient<DispenseRequested>>,
    mut set_amounts: MessageReader<FromClient<SetDispenseAmount>>,
    mut fired: MessageWriter<ReactionsFired>,
    mut machines: Query<&mut DispenseAmount>,
    machine_states: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    transforms: Query<&Transform>,
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<&mut Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    // Before this frame's dispenses, so "set 7u, dispense" sent together
    // pours 7u. The panel only offers positive amounts up to 10000u (see
    // `parse_amount`), but a request is trusted input from the network.
    for request in set_amounts.read() {
        if request.amount <= Units::ZERO
            || authorized_machine_actor(
                request.client_id,
                request.turn,
                machine_states.get(request.machine).ok(),
                &[MachineKind::ChemMaster5000],
                &chemists,
                &bodies,
                &bloodstreams,
            )
            .is_none()
        {
            continue;
        }
        if let Ok(mut amount) = machines.get_mut(request.machine) {
            amount.0 = request.amount.min(Units::whole(10_000));
        }
    }
    for request in requests.read() {
        let Some(actor) = authorized_machine_actor(
            request.client_id,
            request.turn,
            machine_states.get(request.machine).ok(),
            &[MachineKind::ChemMaster5000],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        // The panel only ever offers unlocked reagents as live buttons, but
        // a request is trusted input from the network — refusing a locked
        // one here is what actually enforces the lock rather than merely
        // suggesting it.
        if !knowledge.is_reagent_unlocked(&db, request.reagent) {
            continue;
        }
        let Ok(amount) = machines.get(request.machine) else {
            continue;
        };
        let Some(target) = slotted_container(request.machine, &slotted) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(target) else {
            continue;
        };
        let reagent = db.reagents.get(request.reagent);
        let (overflow, report) = container.mutate(&db, |solution| match reagent.key.as_str() {
            "acidic_buffer" | "basic_buffer" if !solution.is_empty() => {
                solution.buffer_ph(
                    if reagent.key == "acidic_buffer" {
                        -BUFFER_PH_STEP
                    } else {
                        BUFFER_PH_STEP
                    },
                    BUFFER_PURITY_COST,
                );
                Units::ZERO
            }
            "acidic_buffer" | "basic_buffer" => amount.0,
            // Stock quality is the ChemMaster's upgrade track. Nothing
            // downstream needs to know: `product_purity` inherits whatever the
            // reactants carry, so a dirty base reagent degrades every step
            // built on it without any chemistry change.
            _ => solution.add_profiled(
                request.reagent,
                amount.0,
                knowledge.dispense_purity(),
                reagent.ph,
            ),
        });
        if let Some(message) = ReactionsFired::from_report(target, &report) {
            fired.write(message);
        }
        if overflow != amount.0 {
            crate::containers::note_loader(&mut commands, target, actor);
            if let Ok(transform) = transforms.get(request.machine) {
                emit_world_sfx(&mut sounds, Sfx::DispensePour, transform.translation);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_adjust_ph(
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<AdjustPhRequested>>,
    mut fired: MessageWriter<ReactionsFired>,
    machine_states: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    mut containers: Query<&mut Container>,
) {
    for request in requests.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machine_states.get(request.machine).ok(),
            &[
                MachineKind::ChemMaster5000,
                MachineKind::Packager,
                MachineKind::ReactionChamber,
            ],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        let target = match request.slot {
            MachineSlot::A => slotted_container(request.machine, &slotted),
            MachineSlot::B => slotted_container_b(request.machine, &slotted_b),
            MachineSlot::C => None,
        };
        let Some(mut container) = target.and_then(|t| containers.get_mut(t).ok()) else {
            continue;
        };
        if container.solution.is_empty() {
            continue;
        }
        let target = target.unwrap();
        let (_, report) = container.mutate(&db, |solution| {
            solution.buffer_ph(
                if request.acidic {
                    -BUFFER_PH_STEP
                } else {
                    BUFFER_PH_STEP
                },
                BUFFER_PURITY_COST,
            );
        });
        if let Some(message) = ReactionsFired::from_report(target, &report) {
            fired.write(message);
        }
    }
}

fn expected_agitation_secs(
    solution: &Solution,
    activation: &ReactionActivation,
    db: &ChemDb,
) -> f32 {
    activation
        .reactions()
        .filter_map(|id| {
            let reaction = db.reactions.get(id);
            let scale = reaction.max_scale(solution)?;
            let rate = reaction.rate?;
            rate.is_positive().then(|| scale.as_f32() / rate.as_f32())
        })
        .fold(0.0_f32, f32::max)
        .max(0.01)
}

/// Uses the active hand's item on the other hand's, whatever that pair means.
///
/// Two pairs mean something today, and they share this one handler because
/// they share the one gesture: both hands full, right click.
///
/// - **Syringe + container** — draws, the same proportional draw a syringe
///   makes from a beaker on the bench. The syringe may be in either hand; the
///   *other* one is the source, so it works whichever way round you picked
///   them up.
/// - **Beaker + beaker** — pours into the other hand, including hazardous
///   reactions. A staged recipe starts an agitation run in your hands, the same
///   provenance-checked combination a Mixing Chamber performs. Nothing else
///   here knows it is not a machine: `AgitationRun` names its destination by
///   entity and `tick_reactions` queries it unfiltered, so a held beaker steps
///   on exactly the same clock.
///
/// A held agitation is the impatient option, deliberately. It costs you both
/// hands for the whole run — you cannot open a door, pick anything up or
/// defend yourself until it finishes — where the Mixing Chamber costs you only
/// the walk to it.
#[allow(clippy::too_many_arguments)]
fn handle_combine_hands(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut fired: MessageWriter<ReactionsFired>,
    mut requests: MessageReader<FromClient<CombineHandsRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    active: Query<&ActiveHand>,
    held: Query<(Entity, &InventorySlot)>,
    running: Query<(), With<AgitationRun>>,
    mut containers: Query<(Entity, &mut Container, Has<Reacting>)>,
) {
    let mut acted = HashSet::new();
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        // One combination per actor per frame: a held mouse button would
        // otherwise draw a syringe dry in three frames.
        if !acted.insert(player) {
            continue;
        }
        if bodies.get(player).is_ok_and(|body| body.0.collapsed)
            || bloodstreams
                .get(player)
                .is_ok_and(|blood| blood.0.incapacitated())
        {
            continue;
        }
        // Both hands must be full, and neither may already be mid-run — the
        // actor carries the `AgitationRun` for a held batch, so one in flight
        // means these hands are busy.
        if running.contains(player) {
            continue;
        }
        let Ok(active_hand) = active.get(player) else {
            continue;
        };
        let Some(tool) = item_in_hand(player, active_hand.0, &held) else {
            continue;
        };
        let Some(other) = item_in_hand(player, active_hand.0.other(), &held) else {
            continue;
        };

        let Ok([(_, tool_container, _), (_, other_container, _)]) =
            containers.get_many([tool, other])
        else {
            continue;
        };
        let tool_kind = tool_container.kind;
        let other_kind = other_container.kind;

        // A syringe draws from whatever the other hand holds. Either hand may
        // be the syringe: the active one is the tool, so a syringe in the off
        // hand means the *container* was the thing you chose to act with, and
        // filling it from a syringe is the same operation read backwards.
        let syringe = |kind| matches!(kind, ContainerKind::Syringe | ContainerKind::SyringeGun);
        if syringe(tool_kind) != syringe(other_kind) {
            let (needle, source) = if syringe(tool_kind) {
                (tool, other)
            } else {
                (other, tool)
            };
            let space = {
                let Ok((_, needle_container, _)) = containers.get(needle) else {
                    continue;
                };
                needle_container.solution.available_volume()
            };
            if !space.is_positive() {
                continue;
            }
            // Proportional, matching `handle_apply_held`'s bench draw: you
            // cannot syringe one reagent out of a mixture and leave the rest.
            let mut drawn = {
                let Ok((_, mut source_container, _)) = containers.get_mut(source) else {
                    continue;
                };
                source_container
                    .mutate(&db, |solution| solution.split(space))
                    .0
            };
            if drawn.is_empty() {
                continue;
            }
            if let Ok((_, mut needle_container, _)) = containers.get_mut(needle) {
                needle_container.mutate(&db, |solution| {
                    let volume = drawn.total_volume();
                    let _ = drawn.transfer_to(solution, volume);
                });
                crate::containers::note_loader(&mut commands, needle, player);
            }
            continue;
        }

        // A sprayer is loaded from the liquid in the other hand. Either hand
        // may be the sprayer, as with the syringe: only one way round means
        // anything, so the sprayer is always the one poured into.
        let liquid = |kind| {
            matches!(
                kind,
                ContainerKind::Beaker
                    | ContainerKind::LargeBeaker
                    | ContainerKind::Bottle
                    | ContainerKind::BulkContainer
            )
        };
        let fill = (liquid(tool_kind) && other_kind.is_spray())
            || (tool_kind.is_spray() && liquid(other_kind));
        let (tool, other) = if fill && tool_kind.is_spray() {
            (other, tool)
        } else {
            (tool, other)
        };

        // Otherwise: two beakers, agitated in the hands. The active hand pours
        // into the other, so the hand you chose is the one left empty-ish and
        // the off hand ends up holding the batch.
        let beaker = |kind| matches!(kind, ContainerKind::Beaker | ContainerKind::LargeBeaker);
        if !fill && !(beaker(tool_kind) && beaker(other_kind)) {
            continue;
        }
        let Ok(
            [(_, mut source_container, source_reacting), (_, mut destination_container, destination_reacting)],
        ) = containers.get_many_mut([tool, other])
        else {
            continue;
        };
        // Ordinary pouring needs no staged recipe and retains all reaction
        // effects, including explosions, through the normal hazard pipeline.
        let activation = db
            .reactions
            .activate_agitation(&source_container.solution, &destination_container.solution);
        // A sprayer is only ever loaded, never a reaction vessel.
        let can_agitate = !fill
            && !activation.is_empty()
            && !source_reacting
            && !destination_reacting
            && !chem_sim::is_reacting(&source_container.solution, &db.reactions)
            && !chem_sim::is_reacting(&destination_container.solution, &db.reactions)
            && destination_container.solution.available_volume()
                >= source_container.solution.total_volume();
        if !can_agitate {
            let amount = source_container
                .solution
                .total_volume()
                .min(destination_container.solution.available_volume());
            if !amount.is_positive() {
                continue;
            }
            let (mut moved, source_report) =
                source_container.mutate(&db, |solution| solution.split(amount));
            let (_, report) = destination_container.mutate(&db, |solution| {
                let before = solution.total_volume().as_f32();
                let added = moved.total_volume().as_f32();
                solution.temperature.0 = (solution.temperature.0 * before
                    + moved.temperature.0 * added)
                    / (before + added);
                let volume = moved.total_volume();
                let _ = moved.transfer_to(solution, volume);
            });
            for (entity, report) in [(tool, source_report), (other, report)] {
                if let Some(message) = ReactionsFired::from_report(entity, &report) {
                    fired.write(message);
                }
            }
            crate::containers::note_loader(&mut commands, other, player);
            continue;
        }
        let source_volume = source_container.solution.total_volume();
        let destination_volume = destination_container.solution.total_volume();
        if !source_volume.is_positive()
            || destination_container.solution.available_volume() < source_volume
        {
            continue;
        }
        // The provenance check, unchanged: the two sides must have been in
        // separate containers immediately before they met.
        let combined_temperature = Kelvin(
            (source_container.solution.temperature.0 * source_volume.as_f32()
                + destination_container.solution.temperature.0 * destination_volume.as_f32())
                / (source_volume + destination_volume).as_f32(),
        );
        let moved = source_container
            .solution
            .transfer_to(&mut destination_container.solution, source_volume);
        if moved != source_volume {
            // Capacity was checked before mutation, so this is defensive; the
            // transfer API puts rejected liquid back in the source.
            continue;
        }
        destination_container.solution.temperature = combined_temperature;
        source_container.set_changed();
        destination_container.set_changed();
        crate::containers::note_loader(&mut commands, other, player);

        let expected_secs =
            expected_agitation_secs(&destination_container.solution, &activation, &db);
        let distinct_reagents = destination_container.solution.len();
        // The run rides on the chemist, not on a machine. `tick_reactions`
        // queries `AgitationRun` with no `Machine` filter and steps whatever
        // `destination` names, so this needs no new clock.
        commands.entity(player).insert(AgitationRun {
            destination: other,
            activation,
            elapsed_secs: 0.0,
            expected_secs,
            chemistry_accumulator_secs: 0.0,
            reactions: Vec::new(),
            effects: Vec::new(),
            distinct_reagents,
        });
    }
}

/// How long a package takes to fill in the packager's glass bay.
pub const FILL_SECONDS: f32 = 1.5;

/// A package filling in the packager's glass bay. Replicated once, when it
/// starts; every end advances `elapsed` itself
/// ([`packaging::tick_fills`]), so the fill animates without re-sending the
/// component every frame.
#[derive(Component, Clone, Serialize, Deserialize)]
pub struct Filling {
    pub kind: ContainerKind,
    pub elapsed: f32,
    /// Who it goes to, the label they typed and how much they asked for.
    /// Authority only.
    #[serde(skip)]
    order: Option<(Entity, Option<String>, Option<Units>)>,
    #[serde(skip)]
    shared_output: bool,
}

/// Whether the packager can fill `kind` from `vessel` now.
fn can_package(
    db: &ChemDb,
    kind: ContainerKind,
    vessel: &Solution,
    stock: &ContainerStock,
) -> bool {
    !vessel.is_empty()
        && stock.count(kind) > 0
        && (kind.charge_fuse().is_none()
            || vessel
                .iter()
                .any(|(r, _)| db.reagents.get(r).explosive.is_some()))
}

/// Starts filling the chosen form in the glass bay; [`finish_fills`] hands
/// it out. One fill at a time.
#[allow(clippy::too_many_arguments)]
fn handle_package(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<PackageRequested>>,
    machines: Query<(
        &ContainerStock,
        &Buffer,
        &Transform,
        Has<Filling>,
        Has<ContainerSlotC>,
    )>,
    output: Query<(Entity, &InSlotC)>,
    machine_states: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    (bodies, bloodstreams): (Query<&crate::body::Body>, Query<&crate::body::Bloodstream>),
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    mut seen: Local<std::collections::HashMap<(ClientId, Entity), u64>>,
) {
    for request in requests.read() {
        let Some(player) = authorized_machine_actor(
            request.client_id,
            request.turn,
            machine_states.get(request.machine).ok(),
            &[MachineKind::Packager],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        seen.retain(|(_, machine), _| machine_states.contains(*machine));
        let previous = seen
            .entry((request.client_id, request.machine))
            .or_default();
        if request.nonce <= *previous {
            continue;
        }
        *previous = request.nonce;
        if !packaging::FORMS.contains(&request.kind) {
            continue;
        }
        let Ok((stock, vessel, transform, filling, tray)) = machines.get(request.machine) else {
            continue;
        };
        if filling
            || (tray && slotted_container_c(request.machine, &output).is_some())
            || !can_package(&db, request.kind, &vessel.0, stock)
            || request.amount.is_some_and(|amount| !amount.is_positive())
        {
            continue;
        }
        commands.entity(request.machine).insert(Filling {
            kind: request.kind,
            elapsed: 0.0,
            order: Some((player, request.label.clone(), request.amount)),
            shared_output: tray
                && machine_states
                    .get(request.machine)
                    .is_ok_and(|state| state.access.viewer_count(state.in_use_by) > 0),
        });
        emit_world_sfx(&mut sounds, Sfx::BufferTransfer, transform.translation);
    }
}

/// Hands out each package whose fill has run its time, poured from the
/// vessel as it stands then.
#[allow(clippy::too_many_arguments)]
fn finish_fills(
    mut prepared: Option<ResMut<crate::security_case::preparation::PreparedBatches>>,
    mut commands: Commands,
    db: Res<ChemDb>,
    mut machines: Query<(
        Entity,
        &Filling,
        &mut ContainerStock,
        &mut Buffer,
        &Transform,
        Option<&ContainerSlotC>,
    )>,
    output_slots: Query<(Entity, &InSlotC)>,
    active_hands: Query<&ActiveHand>,
    inventory: Query<&InventorySlot>,
    fittings: Query<(&Solid, Option<&Facing>)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut reserved = Vec::new();
    for (machine, filling, mut stock, mut vessel, transform, tray) in &mut machines {
        if filling.elapsed < FILL_SECONDS {
            continue;
        }
        commands.entity(machine).remove::<Filling>();
        let kind = filling.kind;
        let Some((player, label, amount)) = filling.order.clone() else {
            continue;
        };
        if !(can_package(&db, kind, &vessel.0, &stock) && stock.take(kind)) {
            continue;
        }
        let batch_prepared = prepared.as_ref().and_then(|p| p.get(machine, &vessel.0));
        let fill = amount.map_or(kind.capacity(), |amount| amount.min(kind.capacity()));
        let mut portion = vessel.0.split(fill);
        let _ = portion.set_max_volume(kind.capacity());
        let label = label
            .as_deref()
            .map(crate::labels::clean_label)
            .filter(|s| !s.is_empty())
            .or_else(|| Some(automatic_label(&portion, &db)));
        let preferred = active_hands
            .get(player)
            .ok()
            .map(|active| CarrySlot::Hand(active.0));
        let slot = free_carry_slot(player, preferred, &inventory, &reserved);
        let drop_at = fittings.get(machine).map_or(
            transform.translation + Vec3::new(0.0, 0.95, 0.45),
            |(solid, facing)| front_of(transform, solid, facing, kind.dimensions().1 * 0.5),
        );
        let package = spawn_container(&mut commands, kind, drop_at);
        if let Some(prepared) = prepared.as_mut() {
            prepared.set(package, batch_prepared.clone(), &portion);
            prepared.set(machine, batch_prepared, &vessel.0);
        }
        let mut output = commands.entity(package);
        output.insert(Container {
            kind,
            solution: portion,
        });
        if let Some(label) = label {
            output.insert(crate::labels::Label(label));
        }
        // The packager poured it, so they know what is in it - the same
        // rule as every other fill. Without this a fresh bottle read as
        // someone else's, and recipe focus lost the product it had just made.
        crate::containers::note_loader(&mut commands, package, player);
        if let Some(tray) = tray.filter(|_| {
            filling.shared_output && slotted_container_c(machine, &output_slots).is_none()
        }) {
            let at = transform.translation + tray.offset + packaging::input_adjustment(kind);
            commands
                .entity(package)
                .insert((InSlotC(machine), Transform::from_translation(at)));
            emit_world_sfx(&mut sounds, Sfx::PackagePop, at);
            continue;
        }
        if let Some(slot) = slot {
            reserved.push((player, slot));
        }
        place_output(&mut commands, package, player, slot, drop_at);
        emit_world_sfx(&mut sounds, Sfx::PackagePop, drop_at);
    }
}

/// The glassware rack has no panel. Pressed with a beaker in hand, it takes
/// the beaker, contents and all, and stands it on the next free spot for its
/// size; a full rack refuses. Taking one back is an ordinary pickup.
#[allow(clippy::too_many_arguments)]
fn handle_rack(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    racks: Query<(&Machine, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    (bodies, bloodstreams): (Query<&crate::body::Body>, Query<&crate::body::Bloodstream>),
    active: Query<&ActiveHand>,
    inventory: Query<(Entity, &InventorySlot)>,
    containers: Query<&Container>,
    loose: Query<&Transform, (With<Container>, Without<InventorySlot>)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut placed: Vec<Vec3> = Vec::new();
    for request in requests.read() {
        let Ok((machine, rack)) = racks.get(request.target) else {
            continue;
        };
        if machine.kind != MachineKind::GlasswareRack || machine.disabled_for > 0.0 {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        if bodies.get(player).is_ok_and(|body| body.0.collapsed)
            || bloodstreams
                .get(player)
                .is_ok_and(|blood| blood.0.incapacitated())
        {
            continue;
        }
        let Some(beaker) = active_hand_item(player, &active, &inventory) else {
            continue;
        };
        let Ok(container) = containers.get(beaker) else {
            continue;
        };
        let taken = |at: Vec3| {
            placed
                .iter()
                .copied()
                .chain(loose.iter().map(|t| t.translation))
                .any(|p| p.distance(at) < 0.03)
        };
        let Some((_, spot)) = packaging::rack_slots(rack)
            .into_iter()
            .find(|(kind, at)| *kind == container.kind && !taken(*at))
        else {
            continue;
        };
        // Label, batch and agitation describe the liquid, so they stay with it.
        commands
            .entity(beaker)
            .remove::<(HeldBy, InventorySlot)>()
            .insert(Transform::from_translation(spot).with_rotation(rack.rotation));
        placed.push(spot);
        emit_world_sfx(&mut sounds, Sfx::GlassClunk, spot);
    }
}

pub fn automatic_label(solution: &Solution, db: &ChemDb) -> String {
    solution
        .iter()
        .map(|(r, _)| db.reagents.get(r).name.clone())
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Floor level, just clear of a machine's working face.
///
/// Derived from the machine's code-owned collision box, so it lands in front of
/// whichever machine this is, at whatever height that machine stands, rather
/// than at one offset that happened to suit the hall's north wall. The transform
/// deliberately stays at identity scale now that the authored GLB is a child.
pub(crate) fn front_of(
    machine: &Transform,
    solid: &Solid,
    facing: Option<&Facing>,
    lift: f32,
) -> Vec3 {
    // `Vec3::Z` only for a machine that has not been dressed yet, which in
    // practice means a test that spawned one by hand.
    let facing = facing.map_or(Vec3::Z, |facing| facing.0);
    let front = solid.half_extents.dot(facing.abs());
    let floor = machine.translation.y - solid.half_extents.y;
    let spot = machine.translation + facing * (front + 0.35);
    Vec3::new(spot.x, floor + lift, spot.z)
}

/// Gives `item` to the chemist who asked for it, or sets it down in front of
/// the machine if their hands are already full.
///
/// Shared by ejecting and by taking something out of a locker, because both are
/// the same act: the machine is done with it, so it goes back to a place the
/// player can actually get at. The caller removes whatever marker was holding
/// it — [`InSlot`] or [`Stored`] — before calling.
fn give_back(
    commands: &mut Commands,
    item: Entity,
    player: Entity,
    inventory_cell: Option<CarrySlot>,
    machine: &Transform,
    solid: &Solid,
    facing: Option<&Facing>,
    lift: f32,
) {
    place_output(
        commands,
        item,
        player,
        inventory_cell,
        front_of(machine, solid, facing, lift),
    );
}

/// Shared final placement for packaging, ejection and locker collection.
pub(crate) fn place_output(
    commands: &mut Commands,
    item: Entity,
    player: Entity,
    cell: Option<CarrySlot>,
    drop_at: Vec3,
) {
    let mut item = commands.entity(item);
    item.remove::<(HeldBy, InventorySlot)>();
    if let Some(slot) = cell {
        item.insert(InventorySlot {
            owner: player,
            slot,
        });
        if slot.is_hand() {
            item.insert(HeldBy(player));
        }
    } else {
        item.insert(Transform::from_translation(drop_at));
    }
    crate::stagecraft::action(
        commands,
        crate::stagecraft::ActionCue {
            actor: player,
            item: None,
            kind: crate::stagecraft::ActionKind::Apply,
            target: drop_at,
        },
    );
}

/// Ejecting hands the container straight to the chemist rather than guessing
/// a spot for it.
///
/// It used to place it a metre up and half a metre along world `+Z`, which
/// points into the room for the ChemMaster 5000 and the Mixing Chamber and
/// nowhere useful for anything else. The grinder faces `-Z`, so its beaker was ejected
/// *through* the storeroom's south wall and 1.85 m up: gone, silently, with a
/// full batch inside it. Straight into the chemist's hand has no direction to
/// get wrong, and is what they were going to do next anyway.
///
/// Refused outright with empty hands the only way in — unlike
/// [`handle_take`], which still falls back to setting the item down. A locker
/// take always names the one item it means, so a full-handed take has one
/// natural place to land; an eject from multi-slot equipment does not, and a
/// fallback spot shared by several slots would let consecutive ejects overlap.
#[allow(clippy::too_many_arguments)]
fn handle_eject(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<EjectRequested>>,
    machines: Query<(&Machine, &Transform)>,
    active: Query<(), With<AgitationRun>>,
    chemists: Query<(Entity, &Chemist)>,
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    slotted_c: Query<(Entity, &InSlotC)>,
    vessels: Query<&Container>,
    inventory: Query<&InventorySlot>,
    hands: Query<&ActiveHand>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut reserved = Vec::new();
    let mut ejected = HashSet::new();
    for request in requests.read() {
        if active.contains(request.machine) {
            continue;
        }
        let container = match request.slot {
            MachineSlot::A => slotted_container(request.machine, &slotted),
            MachineSlot::B => slotted_container_b(request.machine, &slotted_b),
            MachineSlot::C => slotted_container_c(request.machine, &slotted_c),
        };
        let Some(container) = container else {
            continue;
        };
        if container != request.item {
            continue;
        }
        let Ok((machine, transform)) = machines.get(request.machine) else {
            continue;
        };
        let Some(player) = authorized_container_actor(
            request.client_id,
            request.visit,
            Some(machine),
            &[
                MachineKind::ChemMaster5000,
                MachineKind::Packager,
                MachineKind::Grinder,
                MachineKind::Analyzer,
                MachineKind::DeliveryWindow,
                MachineKind::ReactionChamber,
            ],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        if (machine.in_use_by != Some(player)
            && !vessels.get(container).is_ok_and(portable_container))
            || ejected.contains(&container)
        {
            continue;
        }
        // The active hand first, as for packaging, so the ejected beaker is
        // the one the next machine will load.
        let preferred = hands.get(player).ok().map(|hand| CarrySlot::Hand(hand.0));
        let Some(slot) = free_carry_slot(player, preferred, &inventory, &reserved) else {
            continue;
        };
        reserved.push((player, slot));
        ejected.insert(container);

        match request.slot {
            MachineSlot::A => commands.entity(container).remove::<InSlot>(),
            MachineSlot::B => commands.entity(container).remove::<InSlotB>(),
            MachineSlot::C => commands.entity(container).remove::<InSlotC>(),
        };
        let mut item = commands.entity(container);
        item.insert(InventorySlot {
            owner: player,
            slot,
        });
        if slot.is_hand() {
            item.insert(HeldBy(player));
        }
        if let Ok(vessel) = vessels.get(container) {
            container_moved(
                &mut commands,
                request.machine,
                player,
                vessel.kind,
                ContainerMove::Took,
            );
        }
        emit_world_sfx(&mut sounds, Sfx::Eject, transform.translation);
    }
}

/// Loads the vessel in `from` into a tray of the machine the chemist has open,
/// swapping with whatever already sits there.
///
/// Like walk-up loading, but sourced from any carry slot. A visitor can fill
/// a free tray with a portable vessel. The operator can
/// also swap an occupied tray and load produce into the grinder's hopper.
#[allow(clippy::too_many_arguments)]
fn handle_load(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<LoadRequested>>,
    machines: Query<(
        &Machine,
        &Transform,
        Option<&ContainerSlot>,
        Option<&ContainerSlotB>,
        Option<&ContainerSlotC>,
    )>,
    active: Query<(), With<AgitationRun>>,
    chemists: Query<(Entity, &Chemist)>,
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    slotted_c: Query<(Entity, &InSlotC)>,
    inventory: Query<&InventorySlot>,
    vessels: Query<&Container>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    (stored, parts): (Query<(Entity, &Stored)>, StackParts),
    (sealed, donation_positions): (Query<(), With<DonationSealed>>, Query<&DonationSlot>),
) {
    // Deferred commands are invisible to the queries above, so a second request
    // in the same frame must not reuse a tray or a carry cell already spoken for.
    let mut touched_trays = HashSet::new();
    let mut touched_cells = HashSet::new();
    let mut stored_now: std::collections::HashMap<Entity, Vec<Option<StackKey>>> = default();
    for request in requests.read() {
        if active.contains(request.machine) || !request.from.is_valid() {
            continue;
        }
        let Ok((machine, transform, slot_a, slot_b, slot_c)) = machines.get(request.machine) else {
            continue;
        };
        if machine.kind == MachineKind::Packager && request.slot == MachineSlot::C {
            continue;
        }
        let Some(player) = authorized_container_actor(
            request.client_id,
            request.visit,
            Some(machine),
            &[
                MachineKind::ChemMaster5000,
                MachineKind::Packager,
                MachineKind::Grinder,
                MachineKind::Analyzer,
                MachineKind::DeliveryWindow,
                MachineKind::ReactionChamber,
                MachineKind::Locker,
                MachineKind::SupplyIntake,
            ],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        let item = request.item;
        let Ok(cell) = inventory.get(item) else {
            continue;
        };
        if cell.owner != player || cell.slot != request.from {
            continue;
        }
        let operator = machine.in_use_by == Some(player);
        let vessel = vessels
            .get(item)
            .ok()
            .filter(|container| portable_container(container));
        let storage_capacity = match machine.kind {
            MachineKind::Locker if vessel.is_some() => Some(LOCKER_CAPACITY),
            MachineKind::SupplyIntake if vessel.is_some() && !sealed.contains(request.machine) => {
                Some(DONATION_BOX_CAPACITY)
            }
            MachineKind::Grinder
                if operator && parts.get(item).is_ok_and(|(produce, ..)| produce.is_some()) =>
            {
                Some(HOPPER_CAPACITY)
            }
            _ => None,
        };
        if let Some(capacity) = storage_capacity {
            if touched_cells.contains(&(player, request.from)) {
                continue;
            }
            let pending = stored_now.entry(request.machine).or_default();
            let key = stack_key_of(&parts, item);
            let donation_slot = if machine.kind == MachineKind::SupplyIntake {
                let tray = donation_slots(request.machine, &stored, &donation_positions);
                let Some((index, _)) = tray
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.is_none())
                    .nth(pending.len())
                else {
                    continue;
                };
                Some(DonationSlot(index as u8))
            } else {
                let inside = stored
                    .iter()
                    .filter(|(_, shut_in)| shut_in.0 == request.machine)
                    .map(|(inside, _)| stack_key_of(&parts, inside));
                if spaces(inside.chain(pending.iter().copied()).chain([key])) > capacity {
                    continue;
                }
                None
            };
            pending.push(key);
            touched_cells.insert((player, request.from));
            let mut stored_item = stow(&mut commands, item, request.machine, transform);
            if let Some(slot) = donation_slot {
                stored_item.insert(slot);
            }
            if let Some(vessel) = vessel {
                container_moved(
                    &mut commands,
                    request.machine,
                    player,
                    vessel.kind,
                    ContainerMove::Loaded,
                );
            }
            emit_world_sfx(&mut sounds, Sfx::BackpackStore, transform.translation);
            continue;
        }
        let (offset, occupant) = match request.slot {
            MachineSlot::A => (
                slot_a.map(|s| s.offset),
                slotted_container(request.machine, &slotted),
            ),
            MachineSlot::B => (
                slot_b.map(|s| s.offset),
                slotted_container_b(request.machine, &slotted_b),
            ),
            MachineSlot::C => (
                slot_c.map(|s| s.offset),
                slotted_container_c(request.machine, &slotted_c),
            ),
        };
        let (Some(offset), Some(vessel)) = (offset, vessel) else {
            continue;
        };
        if (!operator && occupant.is_some())
            || touched_trays.contains(&(request.machine, request.slot))
            || touched_cells.contains(&(player, request.from))
        {
            continue;
        }
        touched_trays.insert((request.machine, request.slot));
        touched_cells.insert((player, request.from));
        let offset = adjusted_input_offset(machine.kind, offset, Some(vessel));

        // The old occupant takes the cell the new vessel is leaving.
        if let Some(old) = occupant {
            let mut old = commands.entity(old);
            match request.slot {
                MachineSlot::A => old.remove::<InSlot>(),
                MachineSlot::B => old.remove::<InSlotB>(),
                MachineSlot::C => old.remove::<InSlotC>(),
            };
            old.insert(InventorySlot {
                owner: player,
                slot: request.from,
            });
            if request.from.is_hand() {
                old.insert(HeldBy(player));
            }
        }
        let mut loading = commands.entity(item);
        loading
            .remove::<HeldBy>()
            .remove::<InventorySlot>()
            .remove::<ChildOf>()
            .insert(Transform::from_translation(transform.translation + offset));
        match request.slot {
            MachineSlot::A => loading.insert(InSlot(request.machine)),
            MachineSlot::B => loading.insert(InSlotB(request.machine)),
            MachineSlot::C => loading.insert(InSlotC(request.machine)),
        };
        let action = if machine.kind == MachineKind::Packager && request.slot == MachineSlot::B {
            ContainerMove::Staged
        } else if occupant.is_some() {
            ContainerMove::Swapped
        } else {
            ContainerMove::Loaded
        };
        container_moved(&mut commands, request.machine, player, vessel.kind, action);
        emit_world_sfx(
            &mut sounds,
            Sfx::BeakerPlace,
            transform.translation + offset,
        );
    }
}

fn adjusted_input_offset(kind: MachineKind, offset: Vec3, vessel: Option<&Container>) -> Vec3 {
    if kind == MachineKind::Packager {
        offset
            + vessel.map_or(Vec3::ZERO, |vessel| {
                packaging::input_adjustment(vessel.kind)
            })
    } else {
        offset
    }
}

/// Shuts `item` inside `machine` as stored, out of whoever carried it.
fn stow<'a>(
    commands: &'a mut Commands,
    item: Entity,
    machine: Entity,
    casing: &Transform,
) -> EntityCommands<'a> {
    let mut stowed = commands.entity(item);
    stowed
        .remove::<HeldBy>()
        .remove::<InventorySlot>()
        .remove::<ChildOf>()
        .insert(Stored(machine))
        // Parked inside the casing. It is hidden while stored, so this only
        // matters for the frame it comes back out on and for anything that
        // reads a position regardless.
        .insert(Transform::from_translation(casing.translation));
    stowed
}

/// Pours the beaker loaded in the packager into the packager's own vessel
/// (its [`Buffer`]), or the vessel back into the beaker, as much as fits.
#[allow(clippy::too_many_arguments)]
fn handle_packager_pour(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<PackagerPourRequested>>,
    mut prepared: Option<ResMut<crate::security_case::preparation::PreparedBatches>>,
    mut packagers: Query<(&Machine, &mut Buffer, &Transform), Without<Filling>>,
    chemists: Query<(Entity, &Chemist)>,
    (bodies, bloodstreams): (Query<&crate::body::Body>, Query<&crate::body::Bloodstream>),
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<&mut Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let Ok((machine, mut vessel, transform)) = packagers.get_mut(request.machine) else {
            continue;
        };
        let Some(player) = authorized_machine_actor(
            request.client_id,
            request.turn,
            Some(machine),
            &[MachineKind::Packager],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        let Some(beaker) = slotted_container(request.machine, &slotted) else {
            continue;
        };
        let Ok(mut glass) = containers.get_mut(beaker) else {
            continue;
        };
        let (from, to, source, destination) = if request.into_vessel {
            (beaker, request.machine, &mut glass.solution, &mut vessel.0)
        } else {
            (request.machine, beaker, &mut vessel.0, &mut glass.solution)
        };
        let source_before = prepared.as_ref().and_then(|p| p.get(from, source));
        let destination_before = prepared.as_ref().and_then(|p| p.get(to, destination));
        let was_empty = destination.is_empty();
        let amount = source.total_volume();
        if !source.transfer_to(destination, amount).is_positive() {
            continue;
        }
        if let Some(prepared) = prepared.as_mut() {
            prepared.transfer(
                from,
                to,
                source,
                destination,
                source_before,
                destination_before,
                was_empty,
            );
        }
        crate::containers::note_loader(&mut commands, to, player);
        emit_world_sfx(&mut sounds, Sfx::BufferTransfer, transform.translation);
    }
}

/// Whether a chemist at `at` stands behind a machine only its lab face may
/// work: the mailbox, which couriers post into from the lobby, and a supply
/// intake, whose department collects from the Supply Dock. An unknown position
/// passes, so this only ever refuses someone known to be on the wrong side.
fn from_behind(kind: MachineKind, machine: &Transform, at: Option<&Transform>) -> bool {
    matches!(kind, MachineKind::Mailbox | MachineKind::SupplyIntake)
        && at.is_some_and(|at| !crate::mailbox::on_chemist_side(machine, at.translation))
}

/// Everything shut in `locker`, in a stable order.
///
/// Sorted, because query iteration follows archetype order and shuffles as
/// items go in and out — which would move a row out from under the button the
/// player was about to click.
pub fn stored_in(locker: Entity, stored: &Query<(Entity, &Stored)>) -> Vec<Entity> {
    let mut items: Vec<Entity> = stored
        .iter()
        .filter(|(_, shut_in)| shut_in.0 == locker)
        .map(|(item, _)| item)
        .collect();
    items.sort_unstable_by_key(|item| item.to_bits());
    items
}

pub(crate) fn donation_slots(
    intake: Entity,
    stored: &Query<(Entity, &Stored)>,
    positions: &Query<&DonationSlot>,
) -> [Option<Entity>; DONATION_BOX_CAPACITY] {
    let mut slots = [None; DONATION_BOX_CAPACITY];
    let mut unplaced = Vec::new();
    for item in stored_in(intake, stored) {
        let position = positions.get(item).ok().and_then(|slot| {
            slots.get_mut(usize::from(slot.0)).filter(|slot| slot.is_none())
        });
        if let Some(position) = position {
            *position = Some(item);
        } else {
            unplaced.push(item);
        }
    }
    for (slot, item) in slots.iter_mut().filter(|slot| slot.is_none()).zip(unplaced) {
        *slot = Some(item);
    }
    slots
}

/// Takes one item back out of a locker.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_take(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<TakeRequested>>,
    machines: Query<(
        &Machine,
        &Transform,
        &Solid,
        Option<&Facing>,
        Has<DonationSealed>,
    )>,
    chemists: Query<(Entity, &Chemist)>,
    stored: Query<&Stored>,
    containers: Query<&Container>,
    inventory: Query<&InventorySlot>,
    hands: Query<&ActiveHand>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    positions: Query<&Transform, With<Chemist>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut reserved = Vec::new();
    let mut taken = HashSet::new();
    for request in requests.read() {
        // The item has to be in the locker the message names. Checked rather
        // than trusted: the pair comes off the wire, and without this a client
        // could name any entity in the world and have it handed over.
        let Ok(shut_in) = stored.get(request.item) else {
            continue;
        };
        if shut_in.0 != request.machine {
            continue;
        }
        let Ok((machine, transform, solid, facing, sealed)) = machines.get(request.machine) else {
            continue;
        };
        if sealed {
            continue;
        }
        let Some(player) = authorized_container_actor(
            request.client_id,
            request.visit,
            Some(machine),
            &[
                MachineKind::Locker,
                MachineKind::SupplyIntake,
                MachineKind::Mailbox,
                MachineKind::Grinder,
            ],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        if machine.in_use_by != Some(player)
            && !containers.get(request.item).is_ok_and(portable_container)
        {
            continue;
        }
        // The claim was taken at the lab face, but the wall is thin enough to
        // reach through: nothing comes out to someone who has walked behind it.
        if from_behind(machine.kind, transform, positions.get(player).ok()) {
            continue;
        }
        if machine.kind == MachineKind::SupplyIntake
            && (!positions.get(player).is_ok_and(|at| {
                crate::interaction::authority_target_in_reach(
                    at.translation,
                    transform.translation,
                    crate::interaction::REACH,
                )
            }))
        {
            continue;
        }
        if !taken.insert(request.item) {
            continue;
        }

        let preferred = hands.get(player).ok().map(|hand| CarrySlot::Hand(hand.0));
        let cell = free_carry_slot(player, preferred, &inventory, &reserved);
        if let Some(slot) = cell {
            reserved.push((player, slot));
        }
        commands.entity(request.item).remove::<(Stored, DonationSlot)>();
        give_back(
            &mut commands,
            request.item,
            player,
            cell,
            transform,
            solid,
            facing,
            set_down_lift(containers.get(request.item).ok()),
        );
        if let Ok(vessel) = containers.get(request.item) {
            container_moved(
                &mut commands,
                request.machine,
                player,
                vessel.kind,
                ContainerMove::Took,
            );
        }
        emit_world_sfx(&mut sounds, Sfx::BackpackTake, transform.translation);
    }
}

fn handle_empty(
    mut requests: MessageReader<FromClient<EmptyRequested>>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    active: Query<(), Or<(With<AgitationRun>, With<Filling>)>>,
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    mut containers: Query<&mut Container>,
    mut chambers: Query<&mut Buffer>,
) {
    for request in requests.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[
                MachineKind::ChemMaster5000,
                MachineKind::Packager,
                MachineKind::Grinder,
                MachineKind::Analyzer,
                MachineKind::ReactionChamber,
            ],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        if active.contains(request.machine) {
            continue;
        }
        // The Packager's own vessel can be emptied separately from glassware.
        if machines.get(request.machine).is_ok_and(|m| m.kind == MachineKind::Packager) {
            if let Ok(mut chamber) = chambers.get_mut(request.machine) {
                chamber.0.clear();
            }
            continue;
        }
        let target = match request.slot {
            MachineSlot::A => slotted_container(request.machine, &slotted),
            MachineSlot::B => slotted_container_b(request.machine, &slotted_b),
            MachineSlot::C => None,
        };
        let Some(target) = target else {
            continue;
        };
        if let Ok(mut container) = containers.get_mut(target) {
            container.solution.clear();
        }
    }
}

/// Works out the method behind whatever is in the analyzer.
///
/// This is the reverse-engineering route into a recipe: get hold of a sample
/// by any means — a lucky mix, a vial a crew member left behind — and the
/// machine tells you how it was put together. It is also the anti-softlock, so
/// an order for something unmakeable is never a dead end.
pub(crate) fn handle_analyze(
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<AnalyzeRequested>>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    mut fired: MessageWriter<ReactionsFired>,
    transforms: Query<&Transform>,
    slotted: Query<(Entity, &InSlot)>,
    containers: Query<&Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::Analyzer],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        let Some(target) = slotted_container(request.machine, &slotted) else {
            continue;
        };
        let Ok(container) = containers.get(target) else {
            continue;
        };
        if container.solution.is_empty() {
            continue;
        }
        if let Ok(transform) = transforms.get(request.machine) {
            emit_world_sfx(&mut sounds, Sfx::AnalyzerFinish, transform.translation);
        }

        // Any reaction that produces something in the sample is a reaction the
        // analyzer can account for.
        let identified: Vec<chem_sim::ReactionId> = db
            .reactions
            .iter()
            .filter(|reaction| {
                reaction
                    .product_ids()
                    .any(|product| container.solution.volume_of(product).is_positive())
            })
            .map(|reaction| reaction.id)
            .collect();

        if !identified.is_empty() {
            // No effects: the analyzer identifies a sample, it does not react
            // one. Nothing here can smoke or detonate. `distinct_reagents: 0`
            // deliberately exempts this from the crowd-threshold check in
            // `learn_from_experiments` — see `ReactionsFired::distinct_reagents`.
            fired.write(ReactionsFired {
                chime: true,
                manufacture: Vec::new(),
                source: None,
                reactions: identified,
                container: target,
                effects: Vec::new(),
                distinct_reagents: 0,
            });
        }
    }
}

/// Commits one forecasted separation in the existing sample vessel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_purify(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<PurifyRequested>>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    transforms: Query<&Transform>,
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<&mut Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::Analyzer],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        if slotted_container(request.machine, &slotted) != Some(request.item) {
            continue;
        }
        let Ok(mut container) = containers.get_mut(request.item) else {
            continue;
        };
        let Ok(pass) = hplc::pass(&db, &container.solution, request.forecast.source) else {
            continue;
        };
        // A repeat of an accepted request always quotes a larger input band.
        if pass.report != request.forecast {
            continue;
        }
        container.solution = pass.product;
        commands.entity(request.machine).insert(pass.report);
        if let Ok(transform) = transforms.get(request.machine) {
            emit_world_sfx(&mut sounds, Sfx::AnalyzerFinish, transform.translation);
        }
    }
}

/// Breaks produce down into the loaded beaker.
///
/// Extraction, not chemistry: the yields are absolute quantities out of the
/// data file and the resolver never decides them. It does run *afterwards*
/// though, because the grind goes in through [`Container::mutate`] — so
/// grinding ambrosia into a beaker of radium makes hyronalin, and that counts
/// as a discovery like any other.
#[allow(clippy::too_many_arguments)]
fn handle_grind(
    mut commands: Commands,
    db: Res<ChemDb>,
    catalog: Option<Res<ProduceCatalog>>,
    mut requests: MessageReader<FromClient<GrindRequested>>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&crate::body::Body>,
    bloodstreams: Query<&crate::body::Bloodstream>,
    mut fired: MessageWriter<ReactionsFired>,
    hopper: Query<(
        Entity,
        &Stored,
        &Produce,
        Option<&crate::produce::ProduceResidue>,
    )>,
    transforms: Query<&Transform>,
    slotted: Query<(Entity, &InSlot)>,
    mut containers: Query<&mut Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let Some(catalog) = catalog else {
        return;
    };
    // Despawns are deferred, so two requests this frame would both still see
    // the same plant.
    let mut consumed = HashSet::new();

    for request in requests.read() {
        if authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::Grinder],
            &chemists,
            &bodies,
            &bloodstreams,
        )
        .is_none()
        {
            continue;
        }
        // No beaker means nothing to grind into. The hopper keeps its contents
        // rather than the machine running dry and eating them.
        let Some(target) = slotted_container(request.machine, &slotted) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(target) else {
            continue;
        };

        let mut queued: Vec<_> = hopper
            .iter()
            .filter(|(item, inside, produce, _)| {
                inside.0 == request.machine
                    && !consumed.contains(item)
                    && request.only.is_none_or(|only| **produce == only)
            })
            .collect();
        queued.sort_by_key(|(item, ..)| item.to_bits());
        if request.only.is_some() {
            queued.truncate(1);
        }
        let mut reactions = Vec::new();
        // Accumulated across passes alongside the reactions, for the same
        // reason: grinding the whole hopper is one action to the player, and
        // reporting it as several would spawn several smoke clouds.
        let mut effects = Vec::new();
        // The worst single pass, not a sum — how crowded the beaker ever got
        // during this action is what tells a focused grind from a dumping
        // ground, and each pass's own count already reflects everything
        // still sitting there from the passes before it.
        let mut distinct_reagents = 0;
        let mut ground = 0usize;
        for (item, _, produce, residue) in queued {
            let kind = catalog.get(produce.0);
            let mut dirt = residue.map_or_else(Solution::unbounded, |dirt| dirt.0.clone());

            // Checked before the item is consumed: a full beaker must refuse
            // the plant rather than swallow it and drop the overflow, which is
            // the same contract `Solution::add` holds callers to. A smaller
            // plant further along may still fit.
            if container.solution.available_volume()
                < kind.total_yield(produce.1) + dirt.total_volume()
            {
                continue;
            }

            consumed.insert(item);
            commands.entity(item).despawn();
            ground += 1;
            let (_, report) = container.mutate(&db, |solution| {
                for (reagent, amount) in kind.yields_at(produce.1) {
                    let definition = db.reagents.get(reagent);
                    let _ = solution.add_profiled(reagent, amount, 1.0, definition.ph);
                }
                let _ = dirt.transfer_to(solution, dirt.total_volume());
            });
            reactions.extend(report.fired_reactions());
            effects.extend(report.effects);
            distinct_reagents = distinct_reagents.max(report.distinct_reagents);
        }

        if ground > 0 {
            if let Ok(transform) = transforms.get(request.machine) {
                emit_world_sfx(&mut sounds, Sfx::Grinder, transform.translation);
            }
        }

        if !reactions.is_empty() || !effects.is_empty() {
            fired.write(ReactionsFired {
                chime: true,
                manufacture: Vec::new(),
                source: None,
                reactions,
                container: target,
                effects,
                distinct_reagents,
            });
        }
    }
}

fn resolve_prepared(
    solution: &mut Solution,
    reactions: &chem_sim::ReactionSet,
    dt: f32,
    activation: Option<&crate::bench::BenchAgitation>,
) -> chem_sim::ResolveReport {
    if let Some(active) = activation {
        chem_sim::resolve_step_with_activation(solution, reactions, dt, &active.0)
    } else {
        chem_sim::resolve_step(solution, reactions, dt)
    }
}
fn prepared_is_reacting(
    solution: &Solution,
    reactions: &chem_sim::ReactionSet,
    activation: Option<&crate::bench::BenchAgitation>,
) -> bool {
    if let Some(active) = activation {
        chem_sim::is_reacting_with_activation(solution, reactions, &active.0)
    } else {
        chem_sim::is_reacting(solution, reactions)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Headless tests for the machine wiring: message in, state out, no
    //! window and no renderer. They cover the paths a player can only reach by
    //! clicking, which is exactly where manual testing is least reliable.

    use super::*;
    use crate::containers::ContainerKind;
    use crate::interaction::{MachinePanelAction, MachinePanelClosed, MachinePanelRequested};
    use crate::produce::{CropQuality, ProduceId};
    use chem_sim::ChemData;

    pub(crate) fn test_app() -> App {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should load");

        let catalog = ProduceCatalog::from_config(
            &ron::from_str(include_str!("../../assets/data/station.produce.ron"))
                .expect("produce data should load"),
            &data.reagents,
        );

        // All authored ChemMaster 5000 bases are available from the start; research
        // now advances recipe knowledge and machinery instead of stock access.
        let knowledge = Knowledge::new(&data);

        let mut app = App::new();
        app.insert_resource(ChemDb(data))
            .init_resource::<access::MachineVisitIds>()
            .insert_resource(knowledge)
            .insert_resource(catalog)
            .add_message::<FromClient<DispenseRequested>>()
            .add_message::<FromClient<SetDispenseAmount>>()
            .add_message::<EmitWorldSfx>()
            .add_message::<ReactionsFired>()
            .add_message::<FromClient<InteractRequested>>()
            .add_message::<FromClient<MachinePanelRequested>>()
            .add_message::<ToClients<MachinePanelClosed>>()
            .add_message::<FromClient<GrindRequested>>()
            .add_message::<FromClient<SetTargetTemperature>>()
            .add_message::<FromClient<SetHeaterPower>>()
            .add_message::<FromClient<PackageRequested>>()
            .add_message::<FromClient<PackagerPourRequested>>()
            .add_message::<FromClient<packaging::UseStagedBeaker>>()
            .add_message::<FromClient<PurifyRequested>>()
            .add_message::<FromClient<EjectRequested>>()
            .add_message::<FromClient<LoadRequested>>()
            .add_message::<FromClient<EmptyRequested>>()
            .add_message::<FromClient<TakeRequested>>()
            .add_message::<FromClient<ApplyHeldRequested>>()
            .add_message::<FromClient<CombineHandsRequested>>()
            // What the server tells a client when it grants them a machine.
            // Headless there is nobody to tell, but the writer still has to
            // exist for the system to run.
            .add_message::<ToClients<MachineOpened>>()
            .init_resource::<Time>()
            .add_systems(
                Update,
                (
                    recover_from_emp,
                    access::maintain_access,
                    handle_machine_interact,
                    handle_dispense,
                    handle_combine_hands,
                    (handle_package, finish_fills, handle_rack).chain(),
                    handle_purify,
                    handle_grind,
                    (
                        handle_eject,
                        handle_load,
                        packaging::use_staged_beaker,
                        handle_packager_pour,
                    )
                        .chain(),
                    handle_take,
                    handle_empty,
                    handle_thermostat_controls,
                    handle_overclock_use,
                    tick_overclock,
                    apply_thermostats,
                    cool_to_ambient,
                    tick_reactions,
                )
                    .chain(),
            );
        app
    }

    #[test]
    fn sb18_idle_buffers_share_chemistry_without_replaying_effects() {
        let mut app = test_app();
        let db = app.world().resource::<ChemDb>();
        let ash = db.reagent("ash");
        let mut solution = Solution::unbounded();
        let _ = solution.add(db.reagent("potassium"), Units::whole(5));
        let _ = solution.add(db.reagent("water"), Units::whole(5));
        let buffer = app.world_mut().spawn(Buffer(solution)).id();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
        assert_eq!(
            app.world().get::<Buffer>(buffer).unwrap().0.volume_of(ash),
            Units::whole(10)
        );
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ReactionsFired>>()
                .drain()
                .count(),
            1
        );
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ReactionsFired>>()
                .drain()
                .count(),
            0
        );
    }

    #[test]
    fn emp_lockout_denies_claims_until_the_machine_recovers() {
        let mut app = test_app();
        let player = app.world_mut().spawn_empty().id();
        let machine = app
            .world_mut()
            .spawn(Machine {
                kind: MachineKind::Packager,
                in_use_by: Some(player),
                access: default(),
                disabled_for: 2.0,
            })
            .id();

        assert!(!app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .available_to(player));
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(1.0));
        app.update();
        let state = app.world().get::<Machine>(machine).unwrap();
        assert!(state.disabled_for > 0.0);
        assert_eq!(state.in_use_by, None, "an EMP clears stale ownership");

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(1.1));
        app.update();
        assert!(app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .available_to(player));
    }

    /// A chemist with a connection of their own, as the server sees one.
    fn chemist(app: &mut App) -> (ClientId, Entity) {
        let client = ClientId::Client(app.world_mut().spawn_empty().id());
        let chemist = app
            .world_mut()
            .spawn((
                InteractionMode::default(),
                Chemist { client },
                ActiveHand::default(),
                Transform::from_translation(Vec3::Z),
            ))
            .id();
        (client, chemist)
    }

    fn reagent(app: &App, key: &str) -> ReagentId {
        app.world().resource::<ChemDb>().reagent(key)
    }

    /// The produce kind whose name starts with `prefix`, e.g. "Poppy".
    fn produce(app: &App, prefix: &str) -> ProduceId {
        app.world()
            .resource::<ProduceCatalog>()
            .iter()
            .find(|kind| kind.name.starts_with(prefix))
            .unwrap_or_else(|| panic!("no produce kind named '{prefix}'"))
            .id
    }

    /// A grinder with `hopper` loaded and, optionally, a beaker in the slot.
    fn grinder(app: &mut App, hopper: &[ProduceId], beaker: Option<ContainerKind>) -> Entity {
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Grinder),
                Transform::default(),
                Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id();
        for kind in hopper {
            app.world_mut()
                .spawn((Produce(*kind, CropQuality::Good), Stored(machine)));
        }
        if let Some(kind) = beaker {
            app.world_mut()
                .spawn((Container::new(kind), InSlot(machine)));
        }
        machine
    }

    /// Grinds one `Good` plant of `only`'s kind, or everything.
    fn grind(app: &mut App, machine: Entity, only: Option<ProduceId>) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: GrindRequested {
                turn: 0,
                machine,
                only: only.map(|kind| Produce(kind, CropQuality::Good)),
            },
        });
        app.update();
    }

    /// The plants in `machine`'s hopper, in the order a grind takes them.
    fn hopper_items(app: &mut App, machine: Entity) -> Vec<(Entity, ProduceId)> {
        let mut query = app.world_mut().query::<(Entity, &Stored, &Produce)>();
        let mut items: Vec<_> = query
            .iter(app.world())
            .filter(|(_, inside, _)| inside.0 == machine)
            .map(|(item, _, produce)| (item, produce.0))
            .collect();
        items.sort_by_key(|(item, _)| item.to_bits());
        items
    }

    fn hopper_of(app: &mut App, machine: Entity) -> Vec<ProduceId> {
        hopper_items(app, machine)
            .into_iter()
            .map(|(_, kind)| kind)
            .collect()
    }

    fn request_package(app: &mut App, machine: Entity, kind: ContainerKind) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: PackageRequested {
                turn: 0,
                machine,
                kind,
                label: None,
                amount: None,
                nonce: {
                    static NONCE: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(100);
                    NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                },
            },
        });
        app.update();
        run_fills(app);
    }

    /// Runs every packager fill out, as `tick_fills` would.
    fn run_fills(app: &mut App) {
        let mut fills = app.world_mut().query::<&mut Filling>();
        for mut filling in fills.iter_mut(app.world_mut()) {
            filling.elapsed = FILL_SECONDS;
        }
        app.update();
    }

    /// Plenty of every form, so a test about one rule is not about stock.
    fn full_stock() -> ContainerStock {
        ContainerStock(packaging::FORMS.iter().map(|kind| (*kind, 99)).collect())
    }

    /// A packager with `solution` in its vessel.
    fn packager_with(app: &mut App, solution: Solution) -> Entity {
        app.world_mut()
            .spawn((full_stock(), Buffer(solution), Transform::default()))
            .id()
    }

    /// A claimed packager with an empty vessel.
    fn claimed_packager(app: &mut App) -> (ClientId, Entity) {
        let (client, player) = chemist(app);
        let mut machine_state = Machine::new(MachineKind::Packager);
        machine_state.in_use_by = Some(player);
        let machine = app
            .world_mut()
            .spawn((
                machine_state,
                full_stock(),
                Buffer(Solution::new(ContainerKind::LargeBeaker.capacity())),
                Transform::default(),
            ))
            .id();
        (client, machine)
    }

    fn vessel_mut(app: &mut App, machine: Entity) -> Mut<'_, Buffer> {
        app.world_mut().get_mut::<Buffer>(machine).unwrap()
    }

    /// Packaged output only: the loaded beaker is not a package.
    fn packages(app: &mut App) -> Vec<Container> {
        app.world_mut()
            .query_filtered::<&Container, Without<InSlot>>()
            .iter(app.world())
            .map(|c| Container {
                kind: c.kind,
                solution: c.solution.clone(),
            })
            .collect()
    }

    fn spawn_hplc(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((Machine::new(MachineKind::Analyzer), Transform::default()))
            .id()
    }

    fn purification_request(world: &World, machine: Entity, item: Entity, reagent: ReagentId) -> PurifyRequested {
        let sample = &world.get::<Container>(item).unwrap().solution;
        let forecast = hplc::pass(world.resource::<ChemDb>(), sample, reagent)
            .unwrap()
            .report;
        PurifyRequested {
            turn: 0,
            machine,
            item,
            forecast,
        }
    }

    fn request_purification(app: &mut App, machine: Entity, reagent: ReagentId) {
        let world = app.world_mut();
        let item = world.query::<(Entity, &InSlot)>().iter(world)
            .find_map(|(item, slot)| (slot.0 == machine).then_some(item)).unwrap();
        let message = purification_request(world, machine, item, reagent);
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message,
        });
        app.update();
    }

    #[test]
    fn chemical_charges_require_an_energetic_payload_and_preserve_quality() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let gunpowder = reagent(&app, "gunpowder");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add_profiled(water, Units::whole(50), 0.42, 6.2);
        let machine = packager_with(&mut app, liquid);

        request_package(&mut app, machine, ContainerKind::ChemicalCharge5);
        assert!(
            packages(&mut app).is_empty(),
            "ordinary liquid cannot be disguised as a charge"
        );

        let mut explosive = Solution::unbounded();
        let _ = explosive.add_profiled(gunpowder, Units::whole(50), 0.82, 7.4);
        vessel_mut(&mut app, machine).0 = explosive;
        request_package(&mut app, machine, ContainerKind::ChemicalCharge5);

        let packaged = packages(&mut app);
        let [charge] = packaged.as_slice() else {
            panic!("one charge should be packaged");
        };
        assert_eq!(charge.kind, ContainerKind::ChemicalCharge5);
        assert_eq!(charge.solution.total_volume(), Units::whole(50));
        assert!((charge.solution.purity_of(gunpowder) - 0.82).abs() < 0.001);
        assert!((charge.solution.ph() - 7.4).abs() < 0.001);
    }

    #[test]
    fn the_packager_rejects_retired_ph_paper() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add(water, Units::whole(10));
        let machine = packager_with(&mut app, liquid);
        request_package(&mut app, machine, ContainerKind::PhPaper);
        assert!(packages(&mut app).is_empty());
    }

    #[test]
    fn smoke_projector_packages_a_profiled_payload_and_forged_forms_are_rejected() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add_profiled(water, Units::whole(40), 0.73, 6.4);
        let machine = packager_with(&mut app, liquid);

        request_package(&mut app, machine, ContainerKind::PhPaperStrongBase);
        assert!(
            packages(&mut app).is_empty(),
            "clients cannot mint already-used tools"
        );

        request_package(&mut app, machine, ContainerKind::SmokeProjector);
        let packaged = packages(&mut app);
        let [projector] = packaged.as_slice() else {
            panic!("one projector should be packaged");
        };
        assert_eq!(projector.kind, ContainerKind::SmokeProjector);
        assert_eq!(projector.solution.total_volume(), Units::whole(30));
        assert!((projector.solution.purity_of(water) - 0.73).abs() < 0.001);
        assert!((projector.solution.ph() - 6.4).abs() < 0.001);
    }

    #[test]
    fn packaging_draws_on_stock_and_refuses_when_a_form_runs_out() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add(water, Units::whole(90));
        let machine = packager_with(&mut app, liquid);
        app.world_mut()
            .entity_mut(machine)
            .insert(ContainerStock(vec![(ContainerKind::Bottle, 1)]));

        request_package(&mut app, machine, ContainerKind::Bottle);
        request_package(&mut app, machine, ContainerKind::Bottle);
        request_package(&mut app, machine, ContainerKind::Pill);

        let packaged = packages(&mut app);
        assert_eq!(packaged.len(), 1, "one bottle in stock, nothing else");
        assert_eq!(packaged[0].kind, ContainerKind::Bottle);
        assert_eq!(
            app.world()
                .get::<ContainerStock>(machine)
                .unwrap()
                .count(ContainerKind::Bottle),
            0
        );
        assert_eq!(
            app.world().get::<Buffer>(machine).unwrap().0.total_volume(),
            Units::whole(60),
            "a refused package leaves the beaker alone"
        );
    }

    #[test]
    fn a_package_fills_in_the_bay_before_it_is_handed_out() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add(water, Units::whole(90));
        let machine = packager_with(&mut app, liquid);
        for (nonce, kind) in [(1, ContainerKind::Bottle), (2, ContainerKind::Pill)] {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: PackageRequested {
                    turn: 0,
                    machine,
                    kind,
                    label: None,
                    amount: None,
                    nonce,
                },
            });
            app.update();
        }
        assert!(packages(&mut app).is_empty(), "nothing pops out at once");
        let filling = app.world().get::<Filling>(machine).expect("a fill runs");
        assert_eq!(filling.kind, ContainerKind::Bottle, "one fill at a time");

        app.world_mut().get_mut::<Filling>(machine).unwrap().elapsed = FILL_SECONDS;
        app.update();
        let packaged = packages(&mut app);
        assert_eq!(packaged.len(), 1);
        assert_eq!(packaged[0].kind, ContainerKind::Bottle);
        assert!(app.world().get::<Filling>(machine).is_none());
    }

    #[test]
    fn pressing_the_rack_with_a_beaker_stands_it_on_a_free_spot_still_full() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        let rack_at = Transform::from_xyz(1.0, 0.95, -4.0);
        let rack = app
            .world_mut()
            .spawn((Machine::new(MachineKind::GlasswareRack), rack_at))
            .id();
        let water = reagent(&app, "water");
        let in_hand = |app: &mut App, kind| {
            let mut vessel = Container::new(kind);
            let _ = vessel.solution.add(water, Units::whole(10));
            app.world_mut()
                .spawn((
                    vessel,
                    Transform::default(),
                    HeldBy(player),
                    InventorySlot {
                        owner: player,
                        slot: CarrySlot::Hand(ActiveHand::default().0),
                    },
                ))
                .id()
        };
        let press = |app: &mut App| {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: InteractRequested { target: rack },
            });
            app.update();
        };
        let spots: Vec<_> = packaging::rack_slots(&rack_at)
            .into_iter()
            .filter(|(kind, _)| *kind == ContainerKind::Beaker)
            .map(|(_, at)| at)
            .collect();

        let first = in_hand(&mut app, ContainerKind::Beaker);
        press(&mut app);
        let second = in_hand(&mut app, ContainerKind::Beaker);
        press(&mut app);
        for (beaker, spot) in [(first, spots[0]), (second, spots[1])] {
            let world = app.world();
            assert!(world.get::<InventorySlot>(beaker).is_none());
            assert_eq!(
                world
                    .get::<Container>(beaker)
                    .unwrap()
                    .solution
                    .total_volume(),
                Units::whole(10),
                "the rack keeps what was in the beaker"
            );
            let at = world.get::<Transform>(beaker).unwrap().translation;
            assert!(at.distance(spot) < 0.001, "{at} should be on {spot}");
        }
        assert!(
            app.world()
                .get::<InteractionMode>(player)
                .unwrap()
                .is_roaming(),
            "the rack opens no panel"
        );

        let bottle = in_hand(&mut app, ContainerKind::Bottle);
        press(&mut app);
        assert!(
            app.world().get::<InventorySlot>(bottle).is_some(),
            "a bottle has no spot on the rack"
        );
    }

    #[test]
    fn the_packager_holds_the_beaker_and_pours_between_it_and_its_vessel() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        let mut state = Machine::new(MachineKind::Packager);
        state.in_use_by = Some(player);
        let machine = app
            .world_mut()
            .spawn((
                state,
                full_stock(),
                Buffer(Solution::new(ContainerKind::LargeBeaker.capacity())),
                ContainerSlot { offset: Vec3::ZERO },
                Transform::default(),
            ))
            .id();
        let water = reagent(&app, "water");
        let hand = CarrySlot::Hand(ActiveHand::default().0);
        let mut glass = Container::new(ContainerKind::Beaker);
        let _ = glass.solution.add(water, Units::whole(30));
        let glass = app
            .world_mut()
            .spawn((
                glass,
                HeldBy(player),
                InventorySlot {
                    owner: player,
                    slot: hand,
                },
            ))
            .id();
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: LoadRequested {
                visit: 0,
                machine,
                item: glass,
                slot: MachineSlot::A,
                from: hand,
            },
        });
        app.update();
        assert!(app.world().get::<InSlot>(glass).is_some());
        let volumes = |app: &App| {
            (
                app.world()
                    .get::<Container>(glass)
                    .unwrap()
                    .solution
                    .volume_of(water),
                app.world()
                    .get::<Buffer>(machine)
                    .unwrap()
                    .0
                    .volume_of(water),
            )
        };
        assert_eq!(volumes(&app), (Units::whole(30), Units::ZERO));

        for (into_vessel, expected) in [
            (true, (Units::ZERO, Units::whole(30))),
            (false, (Units::whole(30), Units::ZERO)),
        ] {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: PackagerPourRequested {
                    turn: 0,
                    machine,
                    into_vessel,
                },
            });
            app.update();
            assert_eq!(volumes(&app), expected, "into vessel: {into_vessel}");
        }
    }

    #[test]
    fn a_bulk_container_holds_fifty_units_and_is_not_a_single_dose() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let mut liquid = Solution::unbounded();
        let _ = liquid.add(water, Units::whole(80));
        let machine = packager_with(&mut app, liquid);
        request_package(&mut app, machine, ContainerKind::BulkContainer);
        let packaged = packages(&mut app);
        assert_eq!(packaged[0].solution.total_volume(), Units::whole(50));
        assert!(!ContainerKind::BulkContainer.is_single_dose());
    }

    #[test]
    fn hplc_separates_contaminants_and_recovers_an_authored_inverse() {
        let mut app = test_app();
        let inverse = reagent(&app, "libitoil");
        let medicine = reagent(&app, "libital");
        let water = reagent(&app, "water");
        let chemistry = app.world().resource::<ChemDb>().0.clone();
        app.world_mut()
            .resource_mut::<Knowledge>()
            .unlock_all(&chemistry);
        let machine = spawn_hplc(&mut app);
        let mut sample = Container::new(ContainerKind::LargeBeaker);
        let _ = sample
            .solution
            .add_profiled(inverse, Units::whole(10), 0.30, 8.2);
        let _ = sample
            .solution
            .add_profiled(water, Units::whole(10), 1.0, 7.0);
        let source = app.world_mut().spawn((sample, InSlot(machine))).id();

        request_purification(&mut app, machine, inverse);

        // Half the sample is water, so the column keeps 60% x (1 - 0.5 x 0.5)
        // of the 10u: 4.5u, not the 6u a clean sample would give.
        let refined = app.world().get::<Container>(source).unwrap();
        assert_eq!(refined.solution.volume_of(medicine), Units::from_raw(450));
        assert_eq!(refined.solution.volume_of(water), Units::ZERO);
        assert!((refined.solution.purity_of(medicine) - 0.70).abs() < 0.001);

        let report = app
            .world()
            .get::<HplcReport>(machine)
            .expect("the analyzer should retain its yield report");
        assert_eq!(report.source, inverse);
        assert_eq!(report.product, medicine);
        assert_eq!(report.input_amount, Units::whole(10));
        assert_eq!(report.product_amount, Units::from_raw(450));
        assert_eq!(report.waste_amount, Units::from_raw(1550));
        assert!(report.recovered_inverse);
        assert!((report.input_purity - 0.30).abs() < 0.001);
        assert!((report.product_purity - 0.70).abs() < 0.001);
    }

    #[test]
    fn clamp_swab_hplc_preserves_evidence_identity_and_yields_a_clean_isolate() {
        let mut app = test_app();
        let lube = reagent(&app, "space_lube");
        let machine = spawn_hplc(&mut app);
        let sample = crate::security_case::clamp_swab_for_test(app.world().resource::<ChemDb>());
        let source = app
            .world_mut()
            .spawn((
                sample,
                InSlot(machine),
                crate::analysis_reports::SampleId(88),
                crate::security_case::CaseSample(77),
            ))
            .id();
        request_purification(&mut app, machine, lube);
        // A dirty swab loses more than the clean 10%, but the isolate is still
        // well over the 1u a confident finding needs.
        let refined = app.world().get::<Container>(source).unwrap();
        assert_eq!(refined.solution.total_volume(), Units::from_raw(252));
        assert_eq!(refined.solution.iter().count(), 1);
        assert!((refined.solution.purity_of(lube) - 0.95).abs() < 0.001);
        assert_eq!(
            app.world()
                .get::<crate::analysis_reports::SampleId>(source)
                .unwrap()
                .0,
            88
        );
        assert_eq!(
            app.world()
                .get::<crate::security_case::CaseSample>(source)
                .unwrap()
                .0,
            77
        );
        assert_eq!(
            app.world().get::<HplcReport>(machine).unwrap().waste_amount,
            Units::from_raw(748)
        );
    }

    #[test]
    fn hplc_purifies_a_clean_inverse_pair_member_without_converting_it() {
        let mut app = test_app();
        let medicine = reagent(&app, "libital");
        let harmful_inverse = reagent(&app, "libitoil");
        let chemistry = app.world().resource::<ChemDb>().0.clone();
        app.world_mut()
            .resource_mut::<Knowledge>()
            .unlock_all(&chemistry);
        let machine = spawn_hplc(&mut app);
        let mut sample = Container::new(ContainerKind::LargeBeaker);
        let _ = sample
            .solution
            .add_profiled(medicine, Units::whole(10), 0.80, 8.2);
        let source = app.world_mut().spawn((sample, InSlot(machine))).id();

        request_purification(&mut app, machine, medicine);

        let refined = app.world().get::<Container>(source).unwrap();
        assert_eq!(refined.solution.volume_of(medicine), Units::whole(9));
        assert_eq!(refined.solution.volume_of(harmful_inverse), Units::ZERO);
        let report = app.world().get::<HplcReport>(machine).unwrap();
        assert_eq!(report.product, medicine);
        assert!(!report.recovered_inverse);
    }

    #[test]
    fn purification_keeps_its_quote_in_the_original_vessel_and_discards_waste() {
        let mut app = test_app();
        let medicine = reagent(&app, "libital");
        let filler = reagent(&app, "plant_fibre");
        let chemistry = app.world().resource::<ChemDb>().0.clone();
        app.world_mut()
            .resource_mut::<Knowledge>()
            .unlock_all(&chemistry);
        let (client, owner) = chemist(&mut app);
        let mut state = Machine::new(MachineKind::Analyzer);
        state.in_use_by = Some(owner);
        let machine = app
            .world_mut()
            .spawn((
                state,
                Transform::from_translation(Vec3::new(2.0, 0.6, -1.0)),
            ))
            .id();

        let mut sample = Container::new(ContainerKind::LargeBeaker);
        let _ = sample
            .solution
            .add_profiled(medicine, Units::whole(20), 0.80, 7.0);
        let _ = sample
            .solution
            .add_profiled(filler, Units::whole(20), 0.60, 7.0);
        let loaded = app.world_mut().spawn((sample, InSlot(machine))).id();

        let message = purification_request(app.world(), machine, loaded, medicine);
        let forecast = message.forecast;
        assert_eq!(forecast.product_amount, Units::from_raw(1350));
        assert_eq!(forecast.waste_amount, Units::from_raw(2650));
        assert!((forecast.product_purity - 0.95).abs() < 0.001);
        app.world_mut().write_message(FromClient {
            client_id: client,
            message,
        });
        app.update();

        // The beaker that was loaded is still the loaded one, and it is what
        // holds the purified product.
        assert_eq!(
            app.world().get::<InSlot>(loaded).map(|slot| slot.0),
            Some(machine),
            "the original beaker must stay in the machine"
        );
        let kept = app.world().get::<Container>(loaded).unwrap();
        assert_eq!(kept.solution.sole_reagent(), Some((medicine, forecast.product_amount)));
        assert_eq!(kept.solution.purity_of(medicine), forecast.product_purity);
        assert_eq!(app.world().get::<HplcReport>(machine), Some(&forecast));

        // Only the loaded vessel remains, and nothing else can hold the waste.
        let spares = app
            .world_mut()
            .query::<&Container>()
            .iter(app.world())
            .count();
        assert_eq!(spares, 1, "purifying must not duplicate the sample");
        assert!(app.world().get::<Buffer>(machine).is_none());
    }

    #[test]
    fn a_peer_can_only_purify_its_claimed_analyzer() {
        let mut app = test_app();
        let inverse = reagent(&app, "libitoil");
        let medicine = reagent(&app, "libital");
        let chemistry = app.world().resource::<ChemDb>().0.clone();
        app.world_mut()
            .resource_mut::<Knowledge>()
            .unlock_all(&chemistry);
        let (owner_client, owner) = chemist(&mut app);
        let (intruder_client, _) = chemist(&mut app);
        let mut state = Machine::new(MachineKind::Analyzer);
        state.in_use_by = Some(owner);
        let machine = app.world_mut().spawn((state, Transform::default())).id();
        let mut sample = Container::new(ContainerKind::LargeBeaker);
        let _ = sample
            .solution
            .add_profiled(inverse, Units::whole(10), 0.30, 8.2);
        let source = app.world_mut().spawn((sample, InSlot(machine))).id();
        let request = purification_request(app.world(), machine, source, inverse);

        app.world_mut().write_message(FromClient {
            client_id: intruder_client,
            message: request.clone(),
        });
        app.update();
        assert_eq!(
            app.world()
                .get::<Container>(source)
                .unwrap()
                .solution
                .volume_of(inverse),
            Units::whole(10),
            "another peer must not operate the claimed analyzer"
        );

        app.world_mut().get_mut::<Machine>(machine).unwrap().kind = MachineKind::Packager;
        app.world_mut().write_message(FromClient {
            client_id: owner_client,
            message: request.clone(),
        });
        app.update();
        assert_eq!(
            app.world()
                .get::<Container>(source)
                .unwrap()
                .solution
                .volume_of(inverse),
            Units::whole(10),
            "the right owner cannot forge an analyzer action on another machine kind"
        );

        app.world_mut().get_mut::<Machine>(machine).unwrap().kind = MachineKind::Analyzer;
        app.world_mut().write_message(FromClient {
            client_id: owner_client,
            message: request,
        });
        app.update();
        assert_eq!(
            app.world()
                .get::<Container>(source)
                .unwrap()
                .solution
                .volume_of(medicine),
            Units::whole(6)
        );
    }

    #[test]
    fn hplc_purifies_with_a_fresh_notebook() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let machine = spawn_hplc(&mut app);
        let mut sample = Container::new(ContainerKind::Beaker);
        let _ = sample
            .solution
            .add_profiled(water, Units::whole(10), 0.40, 7.0);
        let source = app.world_mut().spawn((sample, InSlot(machine))).id();

        request_purification(&mut app, machine, water);

        let purified = app.world().get::<Container>(source).unwrap();
        assert_eq!(purified.solution.volume_of(water), Units::whole(9));
        assert!((purified.solution.purity_of(water) - 0.85).abs() < 0.001);
        assert_eq!(
            app.world_mut()
                .query::<&Container>()
                .iter(app.world())
                .count(),
            1,
            "the only vessel is the one the player loaded"
        );
        assert_eq!(
            app.world()
                .get::<HplcReport>(machine)
                .unwrap()
                .waste_amount,
            Units::whole(1)
        );
    }

    #[test]
    fn hplc_rejects_stale_quotes_and_applies_a_replayed_quote_once() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let machine = spawn_hplc(&mut app);
        let mut sample = Container::new(ContainerKind::Beaker);
        let _ = sample.solution.add_profiled(water, Units::whole(10), 0.40, 7.0);
        let item = app.world_mut().spawn((sample, InSlot(machine))).id();
        let stale = purification_request(app.world(), machine, item, water);
        let other = app.world_mut().spawn(Container::new(ContainerKind::Beaker)).id();
        let _ = app.world_mut().get_mut::<Container>(item).unwrap()
            .solution.add_profiled(water, Units::whole(2), 0.40, 7.0);

        app.world_mut().write_message(FromClient { client_id: ClientId::Server, message: stale });
        app.update();
        assert_eq!(slot_contents(&mut app, machine).volume_of(water), Units::whole(12));
        assert!(app.world().get::<HplcReport>(machine).is_none());

        let valid = purification_request(app.world(), machine, item, water);
        let forecast = valid.forecast;
        let mut wrong_vessel = valid.clone();
        wrong_vessel.item = other;
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: wrong_vessel,
        });
        app.update();
        assert!(app.world().get::<HplcReport>(machine).is_none());

        for message in [valid.clone(), valid] {
            app.world_mut().write_message(FromClient { client_id: ClientId::Server, message });
        }
        app.update();
        assert_eq!(slot_contents(&mut app, machine).total_volume(), forecast.product_amount);
        assert_eq!(app.world().get::<HplcReport>(machine), Some(&forecast));
    }

    #[test]
    fn hplc_requires_a_product_and_a_whole_increment_of_waste() {
        let mut app = test_app();
        let water = reagent(&app, "water");
        let machine = spawn_hplc(&mut app);
        let db = app.world().resource::<ChemDb>();
        let mut sample = Container::new(ContainerKind::Beaker);
        let _ = sample.solution.add(water, Units::whole(10));
        assert!(matches!(hplc::pass(db, &sample.solution, water), Err(hplc::Unavailable::AlreadyPure)));

        sample.solution.clear();
        let increment = Units::from_raw(1);
        let _ = sample.solution.add_profiled(water, increment, 0.40, 7.0);
        assert!(matches!(hplc::pass(db, &sample.solution, water), Err(hplc::Unavailable::TooSmall)));

        let _ = sample.solution.add_profiled(water, increment, 0.40, 7.0);
        let item = app.world_mut().spawn((sample, InSlot(machine))).id();
        request_purification(&mut app, machine, water);
        assert_eq!(app.world().get::<Container>(item).unwrap().solution.total_volume(), increment);
        assert_eq!(app.world().get::<HplcReport>(machine).unwrap().waste_amount, increment);
    }

    fn slot_contents(app: &mut App, machine: Entity) -> Solution {
        let mut query = app.world_mut().query::<(&Container, &InSlot)>();
        query
            .iter(app.world())
            .find(|(_, slot)| slot.0 == machine)
            .map(|(container, _)| container.solution.clone())
            .expect("a container should be loaded")
    }

    #[test]
    fn dispensing_the_right_ratio_produces_medicine() {
        let mut app = test_app();
        let chemmaster5000 = app.world_mut().spawn(DispenseAmount(Units::whole(15))).id();
        let beaker = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster5000),
            ))
            .id();

        // 15u each of oxygen, carbon and sugar — the inaprovaline recipe.
        for key in ["oxygen", "carbon", "sugar"] {
            let reagent = reagent(&app, key);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: DispenseRequested {
                    turn: 0,
                    machine: chemmaster5000,
                    reagent,
                },
            });
            app.update();
        }

        let inaprovaline = reagent(&app, "inaprovaline");
        let container = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(
            container.solution.volume_of(inaprovaline),
            Units::whole(45),
            "reactions must run as part of dispensing, not only on demand"
        );
        assert_eq!(container.solution.len(), 1, "reagents should be consumed");
    }

    #[test]
    fn a_chosen_amount_reaches_the_server_and_applies_to_the_same_frames_dispense() {
        let mut app = test_app();
        let chemmaster5000 = app.world_mut().spawn(DispenseAmount(Units::whole(10))).id();
        let beaker = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster5000),
            ))
            .id();
        let water = reagent(&app, "water");
        let set = |amount| FromClient {
            client_id: ClientId::Server,
            message: SetDispenseAmount {
                turn: 0,
                machine: chemmaster5000,
                amount,
            },
        };
        app.world_mut().write_message(set(Units::from_raw(725)));
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: DispenseRequested {
                turn: 0,
                machine: chemmaster5000,
                reagent: water,
            },
        });
        app.update();
        let poured = |app: &App| {
            app.world()
                .get::<Container>(beaker)
                .unwrap()
                .solution
                .volume_of(water)
        };
        assert_eq!(poured(&app), Units::from_raw(725));

        app.world_mut().write_message(set(Units::ZERO));
        app.update();
        assert_eq!(
            app.world().get::<DispenseAmount>(chemmaster5000).unwrap().0,
            Units::from_raw(725),
            "a non-positive amount is refused"
        );
    }

    #[test]
    fn dispensed_purity_follows_the_chemmaster_tier_and_carries_into_products() {
        let mut app = test_app();
        let chemmaster5000 = app.world_mut().spawn(DispenseAmount(Units::whole(15))).id();
        let beaker = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster5000),
            ))
            .id();

        let tier_zero = app.world().resource::<Knowledge>().dispense_purity();
        assert_eq!(tier_zero, crate::knowledge::DISPENSE_PURITY[0]);

        for key in ["oxygen", "carbon", "sugar"] {
            let reagent = reagent(&app, key);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: DispenseRequested {
                    turn: 0,
                    machine: chemmaster5000,
                    reagent,
                },
            });
            app.update();
        }

        // The product inherits the stock it was built from: `product_purity`
        // carries `input_purity` forward and can only ever lower it, which is
        // what makes one number at the dispenser reach the whole recipe tree.
        let inaprovaline = reagent(&app, "inaprovaline");
        let made = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(made.solution.volume_of(inaprovaline), Units::whole(45));
        assert!(
            made.solution.purity_of(inaprovaline) <= tier_zero + f32::EPSILON,
            "a product must never be cleaner than the stock it came from"
        );

        // Buying the whole column makes stock clean, and the same build now
        // comes out clean too.
        {
            let mut knowledge = app.world_mut().resource_mut::<Knowledge>();
            knowledge.award_research(1000);
            while knowledge.buy_upgrade() {}
            assert_eq!(knowledge.dispense_purity(), 1.0);
        }
        let fresh = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster5000),
            ))
            .id();
        app.world_mut().entity_mut(beaker).remove::<InSlot>();
        for key in ["oxygen", "carbon", "sugar"] {
            let reagent = reagent(&app, key);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: DispenseRequested {
                    turn: 0,
                    machine: chemmaster5000,
                    reagent,
                },
            });
            app.update();
        }
        let clean = app.world().get::<Container>(fresh).unwrap();
        assert_eq!(clean.solution.purity_of(inaprovaline), 1.0);
    }

    #[test]
    fn dispensing_sounds_once_only_after_an_accepted_transfer() {
        let mut app = test_app();
        let origin = Vec3::new(4.0, 0.5, -2.0);
        let chemmaster5000 = app
            .world_mut()
            .spawn((
                DispenseAmount(Units::whole(15)),
                Transform::from_translation(origin),
            ))
            .id();
        app.world_mut().spawn((
            Container::new(ContainerKind::LargeBeaker),
            InSlot(chemmaster5000),
        ));
        let oxygen = reagent(&app, "oxygen");

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: DispenseRequested {
                turn: 0,
                machine: chemmaster5000,
                reagent: oxygen,
            },
        });
        app.update();
        let accepted: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0], EmitWorldSfx::new(Sfx::DispensePour, origin));

        let invalid_machine = app.world_mut().spawn_empty().id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: DispenseRequested {
                turn: 0,
                machine: invalid_machine,
                reagent: oxygen,
            },
        });
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .next()
                .is_none(),
            "a rejected request must not predict a physical sound"
        );
    }

    #[test]
    fn crafted_dispensing_requires_mastery_and_uses_calibration_and_capacity() {
        let mut app = test_app();
        let data = app.world().resource::<ChemDb>().0.clone();
        let product = data.reagent("bicaridine");
        let mut knowledge = Knowledge::new(&data);
        knowledge.learn(data.reactions.find("bicaridine").unwrap().id);
        knowledge.mastery.made_recipes.insert("bicaridine".into());
        for _ in 0..4 {
            knowledge.credit_mastery(
                &data,
                [product],
                crate::knowledge::mastery::Contribution::Order,
            );
        }
        app.insert_resource(knowledge);

        let chemmaster5000 = app
            .world_mut()
            .spawn(DispenseAmount(Units::whole(500)))
            .id();
        let beaker = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster5000),
            ))
            .id();

        let dispense = || FromClient {
            client_id: ClientId::Server,
            message: DispenseRequested {
                turn: 0,
                machine: chemmaster5000,
                reagent: product,
            },
        };
        app.world_mut().write_message(dispense());
        app.update();
        assert!(app
            .world()
            .get::<Container>(beaker)
            .unwrap()
            .solution
            .is_empty());
        let purity = {
            let mut knowledge = app.world_mut().resource_mut::<Knowledge>();
            knowledge.credit_mastery(
                &data,
                [product],
                crate::knowledge::mastery::Contribution::Order,
            );
            assert!(knowledge.grant_upgrade());
            knowledge.dispense_purity()
        };
        app.world_mut().write_message(dispense());
        app.update();
        let container = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(
            container.solution.volume_of(product),
            container.kind.capacity()
        );
        assert_eq!(container.solution.purity_of(product), purity);
    }

    #[test]
    fn direct_chemmaster5000_combination_cannot_start_an_agitated_recipe() {
        let mut app = test_app();
        let chemmaster5000 = app.world_mut().spawn(DispenseAmount(Units::whole(15))).id();
        app.world_mut().spawn((
            Container::new(ContainerKind::LargeBeaker),
            InSlot(chemmaster5000),
        ));

        // Oxygen, sugar, then a double helping of carbon: inaprovaline forms,
        // but the leftover carbon shares its beaker and has no provenance.
        for key in ["oxygen", "sugar", "carbon", "carbon"] {
            let reagent = reagent(&app, key);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: DispenseRequested {
                    turn: 0,
                    machine: chemmaster5000,
                    reagent,
                },
            });
            app.update();
        }
        let names = reactions_over(&mut app, 8.0);
        assert!(
            names.iter().any(|key| key == "inaprovaline"),
            "the tutorial recipe should still resolve, got {names:?}"
        );
        assert!(
            !names.iter().any(|key| key == "bicaridine"),
            "ordinary dispensing must not forge staged provenance, got {names:?}"
        );
    }

    // -- reactions that take time ------------------------------------------

    #[test]
    fn a_batch_that_takes_time_is_reported_once_not_once_per_frame() {
        // Bicaridine is rated, so it runs across dozens of frames. One report
        // per frame would mean a recipe with a `Smoke` effect venting a full
        // cloud sixty times, and `knowledge::learn_from_experiments` grading
        // one experiment sixty times over.
        let mut app = test_app();
        let (client, _, _, _) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::LargeBeaker, &[("inaprovaline", 5)]),
            (ContainerKind::LargeBeaker, &[("carbon", 5)]),
        );
        combine(&mut app, client);
        let bicaridine = reaction_id(&app, "bicaridine");

        let reports = fired_over(&mut app, 8.0);
        let mentions = reports
            .iter()
            .filter(|report| report.reactions.contains(&bicaridine))
            .count();
        assert_eq!(mentions, 1, "one batch, one report");
    }

    #[test]
    fn the_crowd_count_is_taken_when_a_batch_starts_not_when_it_ends() {
        // `distinct_reagents` is how discovery tells a focused experiment from
        // a shotgun dump. The resolver eats intermediates as it goes, so read
        // at the *end* of a slow run it flatters a beaker that started as a
        // pile of everything — the exact dump the check exists to refuse.
        let mut app = test_app();
        let (client, _, _, _) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::LargeBeaker, &[("inaprovaline", 5)]),
            (ContainerKind::LargeBeaker, &[("carbon", 5)]),
        );
        combine(&mut app, client);
        let bicaridine = reaction_id(&app, "bicaridine");

        let reports = fired_over(&mut app, 8.0);
        let report = reports
            .iter()
            .find(|report| report.reactions.contains(&bicaridine))
            .expect("the batch should have been reported");
        assert_eq!(
            report.distinct_reagents, 2,
            "two reagents went in; by the end there is only the product left"
        );
    }

    #[test]
    fn a_running_batch_says_so_and_stops_saying_so() {
        // What the panel's "Still reacting…" line reads, and the difference
        // between "not finished yet" and "this is all you are getting".
        let mut app = test_app();
        let (client, player, _, beaker) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::LargeBeaker, &[("inaprovaline", 5)]),
            (ContainerKind::LargeBeaker, &[("carbon", 5)]),
        );
        combine(&mut app, client);

        run_for(&mut app, 0.5);
        assert!(
            app.world().get::<AgitationRun>(player).is_some(),
            "a five-second agitation should not finish in half a second"
        );

        run_for(&mut app, 8.0);
        assert!(app.world().get::<AgitationRun>(player).is_none());
        let container = app.world().get::<Container>(beaker).unwrap();
        let product = container
            .solution
            .volume_of(app.world().resource::<ChemDb>().reagent("bicaridine"));
        assert_eq!(product, Units::whole(10));
    }

    #[test]
    fn an_untouched_beaker_is_never_marked_for_replication() {
        // A `Container` is replicated, so touching one puts it on the wire.
        // Stepping every beaker in the lab every frame must cost nothing until
        // something in one of them actually moves.
        let mut app = test_app();
        let beaker = loose_beaker(&mut app, &[("carbon", 10)]);

        run_for(&mut app, 1.0);
        let tick = app.world().read_change_tick();
        run_for(&mut app, 1.0);

        let container = app
            .world()
            .entity(beaker)
            .get_ref::<Container>()
            .expect("the beaker is still there");
        assert!(
            !container
                .last_changed()
                .is_newer_than(tick, app.world().read_change_tick()),
            "carbon on its own reacts with nothing and must not be re-sent"
        );
    }

    #[test]
    fn a_beaker_emptied_mid_batch_does_not_carry_the_run_into_the_next_one() {
        // Otherwise the next thing poured in inherits the last batch's reagent
        // count and its half-finished list of what fired.
        let mut app = test_app();
        let (client, player, _, beaker) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::LargeBeaker, &[("inaprovaline", 5)]),
            (ContainerKind::LargeBeaker, &[("carbon", 5)]),
        );
        combine(&mut app, client);
        run_for(&mut app, 0.5);
        assert!(app.world().get::<AgitationRun>(player).is_some());

        app.world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .clear();
        run_for(&mut app, 0.5);

        assert!(
            app.world().get::<AgitationRun>(player).is_none(),
            "an interrupted run has to be closed out, not left attached"
        );
    }

    // -----------------------------------------------------------------------
    // The Mixing Chamber's second slot
    // -----------------------------------------------------------------------

    #[test]
    fn ambient_timed_reactions_use_the_same_frame_rate_independent_clock() {
        let mut measured = Vec::new();
        for hz in [30.0_f32, 60.0, 144.0] {
            let data = ChemData::from_ron(
                r#"[
                    (id: "feed", name: "Feed", color: (0.4, 0.4, 0.4), dispensable: true),
                    (id: "product", name: "Product", color: (0.6, 0.6, 0.6)),
                ]"#,
                r#"[
                    (
                        id: "slow_ambient",
                        reactants: [("feed", 1)],
                        products: [("product", 1)],
                        rate: Some(1),
                    ),
                ]"#,
            )
            .expect("the focused ambient fixture should load");
            let feed = data.reagent("feed");
            let product = data.reagent("product");
            let mut container = Container::new(ContainerKind::LargeBeaker);
            assert!(container.solution.add(feed, Units::whole(5)).is_zero());

            let mut app = App::new();
            app.insert_resource(ChemDb(data))
                .init_resource::<Time>()
                .add_message::<ReactionsFired>()
                .add_systems(Update, tick_reactions);
            let beaker = app.world_mut().spawn(container).id();
            let frame = 1.0 / hz;
            let mut elapsed = 0.0;
            loop {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_secs_f32(frame));
                app.update();
                elapsed += frame;
                let contents = &app.world().get::<Container>(beaker).unwrap().solution;
                if contents.volume_of(product) == Units::whole(5)
                    && app.world().get::<Reacting>(beaker).is_none()
                {
                    break;
                }
                assert!(elapsed < 5.2, "ambient batch never finished at {hz}Hz");
            }
            assert!(elapsed + 0.000_1 >= 5.0);
            assert!(elapsed <= 5.0 + CHEMISTRY_QUANTUM_SECS + frame);
            measured.push(elapsed);
        }

        let fastest = measured.iter().copied().fold(f32::INFINITY, f32::min);
        let slowest = measured.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            slowest - fastest <= 1.0 / 30.0 + 0.002,
            "ambient timing drifted with frame rate: {measured:?}"
        );
    }

    #[test]
    fn a_second_beaker_opens_the_full_packager_instead_of_loading() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Packager),
                ContainerSlot { offset: Vec3::ZERO },
                Transform::default(),
            ))
            .id();

        let first = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(chemist)))
            .id();
        press_e(&mut app, client, machine);
        assert_eq!(
            app.world().get::<InSlot>(first).map(|slot| slot.0),
            Some(machine),
            "the first beaker loads"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::Roaming,
            "loading a beaker should not also open the panel"
        );

        let second = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(chemist)))
            .id();
        press_e(&mut app, client, machine);
        assert!(app.world().get::<InSlot>(second).is_none());
        assert_eq!(
            app.world().get::<HeldBy>(second).map(|held| held.0),
            Some(chemist),
            "the second beaker stays in hand"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::UsingMachine(machine),
            "and the panel opens instead"
        );
    }

    #[test]
    fn loading_from_the_pack_swaps_with_the_tray_and_unclaimed_machines_refuse() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ChemMaster5000),
                Transform::default(),
                ContainerSlot { offset: Vec3::Y },
            ))
            .id();
        let loaded = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), InSlot(machine)))
            .id();
        let packed = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Beaker),
                InventorySlot {
                    owner: chemist,
                    slot: CarrySlot::Pack(2),
                },
            ))
            .id();
        let load = |app: &mut App, visit| {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: LoadRequested {
                    visit,
                    machine,
                    item: packed,
                    slot: MachineSlot::A,
                    from: CarrySlot::Pack(2),
                },
            });
            app.update();
        };

        load(&mut app, 0);
        assert!(
            app.world().get::<InSlot>(packed).is_none(),
            "the panel is not open, so the machine is not the sender's to load"
        );

        press_e(&mut app, client, machine);
        let visit = panel_visit(&app, machine, chemist);
        load(&mut app, visit);
        assert!(app.world().get::<InSlot>(packed).is_some());
        assert!(app.world().get::<InventorySlot>(packed).is_none());
        assert!(app.world().get::<InSlot>(loaded).is_none());
        assert_eq!(
            app.world().get::<InventorySlot>(loaded).map(|s| s.slot),
            Some(CarrySlot::Pack(2)),
            "the displaced vessel takes the cell the new one left"
        );
        assert!(app.world().get::<HeldBy>(loaded).is_none());
    }

    #[test]
    fn grinding_produce_yields_its_extract_and_a_contaminant() {
        let mut app = test_app();
        let ambrosia = produce(&app, "Ambrosia");
        let grinder = grinder(&mut app, &[ambrosia], Some(ContainerKind::LargeBeaker));

        grind(&mut app, grinder, Some(ambrosia));

        let dylovene = reagent(&app, "dylovene");
        let fibre = reagent(&app, "plant_fibre");
        let contents = slot_contents(&mut app, grinder);
        assert_eq!(contents.volume_of(dylovene), Units::whole(12));
        assert_eq!(contents.volume_of(fibre), Units::whole(8));
        assert!(hopper_of(&mut app, grinder).is_empty(), "the plant is consumed");
    }

    /// Whatever a crop picked up in its bed (leftover pesticide, a tainted
    /// fertiliser) comes out of the grinder with it. A hopper loaded without
    /// residue, as after a reload, grinds clean.
    #[test]
    fn grinding_tainted_produce_carries_its_residue_into_the_beaker() {
        let mut app = test_app();
        let ambrosia = produce(&app, "Ambrosia");
        let amanitin = reagent(&app, "amanitin");
        let grinder = grinder(
            &mut app,
            &[ambrosia, ambrosia],
            Some(ContainerKind::LargeBeaker),
        );
        let mut dirt = Solution::unbounded();
        let _ = dirt.add(amanitin, Units::whole(5));
        let (first, _) = hopper_items(&mut app, grinder)[0];
        app.world_mut()
            .entity_mut(first)
            .insert(crate::produce::ProduceResidue(dirt));

        grind(&mut app, grinder, Some(ambrosia));
        assert_eq!(
            slot_contents(&mut app, grinder).volume_of(amanitin),
            Units::whole(5)
        );
        grind(&mut app, grinder, Some(ambrosia));
        assert_eq!(
            slot_contents(&mut app, grinder).volume_of(amanitin),
            Units::whole(5),
            "the second plant was clean"
        );
        assert!(hopper_of(&mut app, grinder).is_empty());
    }

    #[test]
    fn ground_produce_is_impure_until_the_chemmaster_has_had_it() {
        // The whole reason the grinder is worth having *and* worth cleaning up
        // after. Fast to a useful chemical, never deliverable as it comes out.
        use crate::orders::{grade, Outcome, Wanted};

        let mut app = test_app();
        let ambrosia = produce(&app, "Ambrosia");
        let grinder = grinder(
            &mut app,
            &[ambrosia, ambrosia],
            Some(ContainerKind::LargeBeaker),
        );
        grind(&mut app, grinder, None);

        let dylovene = reagent(&app, "dylovene");
        let dirty = slot_contents(&mut app, grinder);
        let db = app.world().resource::<ChemDb>();
        assert_eq!(
            grade(
                Wanted::Exact(dylovene),
                Units::whole(24),
                &dirty,
                ContainerKind::LargeBeaker,
                db,
            )
            .0,
            Outcome::Impure,
            "plant fibre rides along, so a straight grind cannot be handed over"
        );

        // What the Mixing Chamber does: pull the one reagent out into clean glass.
        let mut clean = Solution::new(ContainerKind::Beaker.capacity());
        let _ = clean.add(dylovene, dirty.volume_of(dylovene));
        assert_eq!(
            grade(
                Wanted::Exact(dylovene),
                Units::whole(24),
                &clean,
                ContainerKind::Beaker,
                db,
            )
            .0,
            Outcome::Success
        );
    }

    #[test]
    fn grinding_into_a_full_beaker_keeps_the_produce() {
        // Refusing costs the player a click. Grinding anyway and dropping the
        // overflow costs them a plant they cannot get back, and `Solution::add`
        // holds every caller to that same rule.
        let mut app = test_app();
        let poppy = produce(&app, "Poppy");
        let grinder = grinder(&mut app, &[poppy], Some(ContainerKind::Pill));

        // A 20u pill cannot take a poppy's 20u of yield *and* what is already
        // in it, so top it up first.
        let water = reagent(&app, "water");
        {
            let mut query = app.world_mut().query::<&mut Container>();
            let mut container = query.single_mut(app.world_mut()).unwrap();
            let _ = container.solution.add(water, Units::whole(15));
        }

        grind(&mut app, grinder, None);

        assert_eq!(
            hopper_of(&mut app, grinder),
            [poppy],
            "no room means the plant stays in the hopper"
        );
        let bicaridine = reagent(&app, "bicaridine");
        assert_eq!(
            slot_contents(&mut app, grinder).volume_of(bicaridine),
            Units::ZERO
        );
    }

    #[test]
    fn grinding_with_no_beaker_loaded_keeps_the_produce() {
        let mut app = test_app();
        let aloe = produce(&app, "Aloe");
        let grinder = grinder(&mut app, &[aloe], None);

        grind(&mut app, grinder, None);

        assert_eq!(
            hopper_of(&mut app, grinder),
            [aloe],
            "nothing to grind into means nothing is ground"
        );
    }

    #[test]
    fn grinding_into_a_loaded_beaker_does_not_bypass_agitation() {
        // Dylovene extracted into a beaker already holding radium has every
        // ingredient for hyronalin, but both recipe sides now share one vessel.
        let mut app = test_app();
        let ambrosia = produce(&app, "Ambrosia");
        let grinder = grinder(&mut app, &[ambrosia], Some(ContainerKind::LargeBeaker));

        let radium = reagent(&app, "radium");
        {
            let mut query = app.world_mut().query::<&mut Container>();
            let mut container = query.single_mut(app.world_mut()).unwrap();
            let _ = container.solution.add(radium, Units::whole(12));
        }

        grind(&mut app, grinder, Some(ambrosia));
        let names = reactions_over(&mut app, 8.0);
        assert!(
            !names.iter().any(|key| key == "hyronalin"),
            "a grinder must not counterfeit a staged mix, got {names:?}"
        );
    }

    #[test]
    fn produce_cannot_be_loaded_into_a_machine_that_is_not_the_grinder() {
        // Without the guard, holding a plant and pressing E on the ChemMaster 5000
        // parks it in the beaker slot, where it does nothing and blocks the
        // slot with no way to tell the player why.
        let mut app = test_app();
        let poppy = produce(&app, "Poppy");
        let chemmaster5000 = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ChemMaster5000),
                ContainerSlot { offset: Vec3::ZERO },
                Transform::default(),
            ))
            .id();

        let (client, chemist) = chemist(&mut app);
        let item = app
            .world_mut()
            .spawn((
                Produce(poppy, CropQuality::Good),
                HeldBy(chemist),
                InventorySlot {
                    owner: chemist,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: InteractRequested {
                target: chemmaster5000,
            },
        });
        app.update();

        assert!(
            app.world().get::<InSlot>(item).is_none(),
            "produce must not end up in a beaker slot"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::UsingMachine(chemmaster5000),
            "it should just open the panel instead"
        );
    }

    #[test]
    fn using_the_grinder_with_produce_in_hand_loads_the_hopper() {
        let mut app = test_app();
        let aloe = produce(&app, "Aloe");
        let machine = grinder(&mut app, &[], None);
        app.world_mut()
            .entity_mut(machine)
            .insert(ContainerSlot { offset: Vec3::ZERO });

        let (client, chemist) = chemist(&mut app);
        let item = app
            .world_mut()
            .spawn((
                Produce(aloe, CropQuality::Good),
                HeldBy(chemist),
                InventorySlot {
                    owner: chemist,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: InteractRequested { target: machine },
        });
        app.update();

        assert_eq!(hopper_of(&mut app, machine), [aloe]);
        assert!(
            app.world().get::<HeldBy>(item).is_none(),
            "the plant leaves the hand for the hopper"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::Roaming,
            "loading the hopper should not also open the panel"
        );
    }

    #[test]
    fn grinding_one_kind_leaves_the_rest_of_the_hopper() {
        let mut app = test_app();
        let ambrosia = produce(&app, "Ambrosia");
        let poppy = produce(&app, "Poppy");
        let grinder = grinder(
            &mut app,
            &[ambrosia, poppy, ambrosia],
            Some(ContainerKind::LargeBeaker),
        );

        grind(&mut app, grinder, Some(poppy));

        assert_eq!(hopper_of(&mut app, grinder), [ambrosia, ambrosia]);
        let bicaridine = reagent(&app, "bicaridine");
        assert_eq!(
            slot_contents(&mut app, grinder).volume_of(bicaridine),
            Units::whole(10)
        );
    }

    #[test]
    fn a_prime_plant_grinds_more_extract_and_the_same_fibre_as_a_poor_one() {
        let mut app = test_app();
        let poppy = produce(&app, "Poppy");
        let machine = grinder(&mut app, &[], Some(ContainerKind::LargeBeaker));
        for quality in [CropQuality::Poor, CropQuality::Prime] {
            app.world_mut()
                .spawn((Produce(poppy, quality), Stored(machine)));
        }
        let bicaridine = reagent(&app, "bicaridine");
        let fibre = reagent(&app, "plant_fibre");
        let mut ground = Vec::new();
        for quality in [CropQuality::Prime, CropQuality::Poor] {
            let before = slot_contents(&mut app, machine);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: GrindRequested {
                    turn: 0,
                    machine,
                    only: Some(Produce(poppy, quality)),
                },
            });
            app.update();
            let after = slot_contents(&mut app, machine);
            ground.push((
                after.volume_of(bicaridine) - before.volume_of(bicaridine),
                after.volume_of(fibre) - before.volume_of(fibre),
            ));
        }

        // Base poppy is 10 bicaridine: x1.3 and x0.6.
        assert_eq!(ground[0].0, Units::whole(13));
        assert_eq!(ground[1].0, Units::whole(6));
        assert_eq!(ground[0].1, ground[1].1);
        assert!(hopper_of(&mut app, machine).is_empty());
    }

    #[test]
    fn a_plant_in_the_pack_loads_into_the_hopper_until_it_is_full() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let kinds: Vec<_> = app
            .world()
            .resource::<ProduceCatalog>()
            .iter()
            .map(|kind| kind.id)
            .take(HOPPER_CAPACITY + 1)
            .collect();
        // Every space but one taken, each by a different kind.
        let machine = grinder(&mut app, &kinds[..HOPPER_CAPACITY - 1], None);
        let pack = |app: &mut App, kind, slot| {
            app.world_mut()
                .spawn((
                    Produce(kind, CropQuality::Good),
                    InventorySlot {
                        owner: chemist,
                        slot,
                    },
                ))
                .id()
        };
        let last_space = pack(&mut app, kinds[HOPPER_CAPACITY - 1], CarrySlot::Pack(0));
        let no_room = pack(&mut app, kinds[HOPPER_CAPACITY], CarrySlot::Pack(1));
        press_e(&mut app, client, machine);
        let visit = panel_visit(&app, machine, chemist);
        for (item, from) in [
            (last_space, CarrySlot::Pack(0)),
            (no_room, CarrySlot::Pack(1)),
        ] {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: LoadRequested {
                    visit,
                    machine,
                    item,
                    slot: MachineSlot::A,
                    from,
                },
            });
        }
        app.update();

        assert_eq!(
            app.world().get::<Stored>(last_space).map(|s| s.0),
            Some(machine)
        );
        assert!(app.world().get::<InventorySlot>(last_space).is_none());
        assert!(app.world().get::<Stored>(no_room).is_none(), "the hopper is full");
        assert_eq!(
            app.world().get::<InventorySlot>(no_room).map(|s| s.slot),
            Some(CarrySlot::Pack(1))
        );
    }

    #[test]
    fn a_plant_loaded_by_mistake_comes_back_out_of_the_hopper() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let aloe = produce(&app, "Aloe");
        let machine = grinder(&mut app, &[aloe], None);
        let (plant, _) = hopper_items(&mut app, machine)[0];
        press_e(&mut app, client, machine);
        let visit = panel_visit(&app, machine, chemist);

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: TakeRequested {
                visit,
                machine,
                item: plant,
            },
        });
        app.update();

        assert!(hopper_of(&mut app, machine).is_empty());
        assert_eq!(
            app.world().get::<HeldBy>(plant).map(|held| held.0),
            Some(chemist)
        );
    }

    #[test]
    fn ejecting_puts_the_beaker_in_the_chemists_hand() {
        // The bug: eject placed the container at a fixed `machine + (0, 1, 0.55)`,
        // which is only "in front and on top" for the two machines that happen
        // to face world `+Z`. The grinder faces `-Z` against the storeroom's
        // south wall, so its beaker was posted through the wall 1.85 m up and
        // was simply gone — full batch and all, with nothing said.
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let machine = grinder(&mut app, &[], Some(ContainerKind::Beaker));
        app.world_mut()
            .entity_mut(machine)
            .insert(Facing(Vec3::NEG_Z));

        let beaker = {
            let mut query = app.world_mut().query_filtered::<Entity, With<InSlot>>();
            query.single(app.world()).expect("a beaker is loaded")
        };

        press_e(&mut app, client, machine);
        let visit = panel_visit(&app, machine, chemist);

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: EjectRequested {
                visit,
                machine,
                item: beaker,
                slot: MachineSlot::A,
            },
        });
        app.update();

        assert!(
            app.world().get::<InSlot>(beaker).is_none(),
            "the slot has to be freed either way"
        );
        assert_eq!(
            app.world().get::<HeldBy>(beaker).map(|held| held.0),
            Some(chemist),
            "an ejected beaker goes to the one place that has no direction to \
             get wrong: the hand of whoever pressed the button"
        );
    }

    #[test]
    fn ejecting_with_full_hands_is_refused() {
        // Used to set the beaker down in front of the machine instead. That
        // fallback needed a spot per *machine*, and the Mixing Chamber's
        // second slot has no natural one to reuse — two ejects in a row with
        // full hands would have landed both beakers in exactly the same
        // place. Refusing outright has no such edge case and matches what a
        // chemist would expect: hands are visibly full.
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let machine = grinder(&mut app, &[], Some(ContainerKind::Beaker));
        app.world_mut()
            .entity_mut(machine)
            .insert(Facing(Vec3::NEG_Z));
        // Already carrying something else, so there is nowhere to hand it.
        app.world_mut()
            .spawn((Container::new(ContainerKind::Bottle), HeldBy(chemist)));

        let beaker = {
            let mut query = app.world_mut().query_filtered::<Entity, With<InSlot>>();
            query.single(app.world()).expect("a beaker is loaded")
        };

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: EjectRequested {
                visit: 0,
                machine,
                item: beaker,
                slot: MachineSlot::A,
            },
        });
        app.update();

        assert!(
            app.world().get::<InSlot>(beaker).is_some(),
            "the beaker stays put rather than landing anywhere unexpected"
        );
        assert!(app.world().get::<HeldBy>(beaker).is_none());
    }

    #[test]
    fn ejecting_from_a_machine_someone_else_is_working_is_refused() {
        // Ejecting used to put the beaker on the floor, where anybody could
        // have picked it up anyway. It puts it in a *hand* now, and the hand
        // belongs to whoever sent the message — so without this a client could
        // pull the other chemist's batch out of the grinder from across the
        // lab, in the middle of their grind.
        let mut app = test_app();
        let (client, _) = chemist(&mut app);
        let (_, other) = chemist(&mut app);
        let machine = grinder(&mut app, &[], Some(ContainerKind::Beaker));
        app.world_mut()
            .entity_mut(machine)
            .insert(Facing(Vec3::NEG_Z));
        app.world_mut()
            .get_mut::<Machine>(machine)
            .unwrap()
            .in_use_by = Some(other);

        let beaker = {
            let mut query = app.world_mut().query_filtered::<Entity, With<InSlot>>();
            query.single(app.world()).expect("a beaker is loaded")
        };

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: EjectRequested {
                visit: 0,
                machine,
                item: beaker,
                slot: MachineSlot::A,
            },
        });
        app.update();

        assert!(
            app.world().get::<InSlot>(beaker).is_some(),
            "it stays where the chemist who claimed the machine put it"
        );
        assert!(app.world().get::<HeldBy>(beaker).is_none());
    }

    /// A locker, and a chemist standing at it holding `item`.
    fn locker(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                Machine::new(MachineKind::Locker),
                Transform::default(),
                Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id()
    }

    #[test]
    fn front_of_uses_collision_geometry_with_an_identity_scale_root() {
        let machine = Transform::from_translation(Vec3::new(4.0, 0.575, 4.6));
        let solid = Solid {
            half_extents: Vec3::new(1.7, 0.575, 0.35),
        };

        let spot = front_of(&machine, &solid, Some(&Facing(Vec3::NEG_Z)), 0.08);

        assert_eq!(machine.scale, Vec3::ONE);
        assert!(
            spot.distance(Vec3::new(4.0, 0.08, 3.9)) < 0.000_01,
            "set-down spot {spot} did not use the delivery counter's collider"
        );
    }

    fn press_e(app: &mut App, client: ClientId, target: Entity) {
        // Older fixtures described carrying with `HeldBy` alone. Production
        // items always have an `InventorySlot`; complete that relation here so
        // these tests exercise the same active-hand selection as the game.
        let missing = {
            let mut query = app
                .world_mut()
                .query_filtered::<(Entity, &HeldBy), Without<InventorySlot>>();
            query
                .iter(app.world())
                .map(|(item, held)| (item, held.0))
                .collect::<Vec<_>>()
        };
        for (item, owner) in missing {
            app.world_mut().entity_mut(item).insert(InventorySlot {
                owner,
                slot: CarrySlot::Hand(Hand::Right),
            });
        }
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: InteractRequested { target },
        });
        app.update();
    }

    #[test]
    fn a_locker_takes_whatever_is_in_hand_and_gives_it_back() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let locker = locker(&mut app);
        let beaker = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(chemist)))
            .id();

        press_e(&mut app, client, locker);
        assert_eq!(
            app.world().get::<Stored>(beaker).map(|stored| stored.0),
            Some(locker),
        );
        assert!(
            app.world().get::<HeldBy>(beaker).is_none(),
            "it is on the shelf now, not in a hand"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::Roaming,
            "putting something away should not also open the panel"
        );

        // Taking from storage is a panel action, so claim the locker just as
        // a real player must after putting the first item away.
        press_e(&mut app, client, locker);
        let visit = panel_visit(&app, locker, chemist);

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: TakeRequested {
                visit,
                machine: locker,
                item: beaker,
            },
        });
        app.update();

        assert!(app.world().get::<Stored>(beaker).is_none());
        assert_eq!(
            app.world().get::<HeldBy>(beaker).map(|held| held.0),
            Some(chemist),
        );
    }

    #[test]
    fn machine_interaction_uses_the_active_hand_when_both_are_full() {
        let mut app = test_app();
        let (client, player, left, right) = both_hands(
            &mut app,
            Hand::Left,
            (ContainerKind::Bottle, &[("water", 5)]),
            (ContainerKind::Beaker, &[("sugar", 5)]),
        );
        let locker = locker(&mut app);

        press_e(&mut app, client, locker);

        assert_eq!(
            app.world().get::<Stored>(left).map(|stored| stored.0),
            Some(locker)
        );
        assert!(app.world().get::<InventorySlot>(left).is_none());
        assert_eq!(
            app.world().get::<InventorySlot>(right),
            Some(&InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Right),
            })
        );
    }

    #[test]
    fn a_locker_stores_things_that_are_not_containers() {
        // The whole reason it is a locker and not a beaker rack. Produce is the
        // one non-container that already exists; anything added later takes
        // this path without the locker learning about it.
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let locker = locker(&mut app);
        let aloe = produce(&app, "Aloe");
        let item = app
            .world_mut()
            .spawn((Produce(aloe, CropQuality::Good), HeldBy(chemist)))
            .id();

        press_e(&mut app, client, locker);

        assert_eq!(
            app.world().get::<Stored>(item).map(|stored| stored.0),
            Some(locker),
            "a locker with no hopper must not eat the plant the way the \
             grinder does"
        );
        assert!(app.world().get_entity(item).is_ok());
    }

    #[test]
    fn a_full_locker_opens_its_panel_instead_of_refusing_in_silence() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let locker = locker(&mut app);
        // Nothing that stacks: every one takes its own space.
        for _ in 0..LOCKER_CAPACITY {
            app.world_mut().spawn(Stored(locker));
        }
        let beaker = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(chemist)))
            .id();

        press_e(&mut app, client, locker);

        assert!(
            app.world().get::<Stored>(beaker).is_none(),
            "the thirteenth item must not go in"
        );
        assert_eq!(
            app.world().get::<HeldBy>(beaker).map(|held| held.0),
            Some(chemist),
            "and must stay in hand rather than being dropped on the floor"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::UsingMachine(locker),
            "the panel is what tells the player the locker is full"
        );
    }

    #[test]
    fn a_full_locker_still_takes_one_more_for_a_stack_with_room() {
        let stores = |held: Option<crate::labels::Label>| {
            let mut app = test_app();
            let (client, chemist) = chemist(&mut app);
            let locker = locker(&mut app);
            for _ in 0..LOCKER_CAPACITY - 1 {
                app.world_mut().spawn(Stored(locker));
            }
            // The last space: a stack of one empty beaker.
            app.world_mut()
                .spawn((Container::new(ContainerKind::Beaker), Stored(locker)));
            let beaker = app
                .world_mut()
                .spawn((Container::new(ContainerKind::Beaker), HeldBy(chemist)))
                .id();
            if let Some(label) = held {
                app.world_mut().entity_mut(beaker).insert(label);
            }
            press_e(&mut app, client, locker);
            app.world().get::<Stored>(beaker).is_some()
        };
        assert!(stores(None), "a matching empty beaker joins the stack");
        assert!(
            !stores(Some(crate::labels::Label("acid".into()))),
            "a labelled one is its own thing and needs a space of its own"
        );
    }

    /// A department collects from behind its box's wall, within reach of it:
    /// from there nothing is loaded in and the panel does not open.
    #[test]
    fn a_supply_intake_only_works_from_its_lab_face() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let intake = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::SupplyIntake),
                Transform::default(),
                Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id();
        let bottle = app
            .world_mut()
            .spawn((HeldBy(chemist), Container::new(ContainerKind::Bottle)))
            .id();

        app.world_mut()
            .entity_mut(chemist)
            .insert(Transform::from_xyz(0.0, 0.0, -1.0));
        press_e(&mut app, client, intake);
        assert!(app.world().get::<Stored>(bottle).is_none(), "not from behind");
        assert!(app.world().get::<Machine>(intake).unwrap().in_use_by.is_none());

        app.world_mut()
            .entity_mut(chemist)
            .insert(Transform::from_xyz(0.0, 0.0, 1.0));
        press_e(&mut app, client, intake);
        assert_eq!(app.world().get::<Stored>(bottle).map(|s| s.0), Some(intake));
    }

    #[test]
    fn the_donation_box_takes_four_bottles_and_nothing_once_sent() {
        let mut app = test_app();
        let (client, chemist) = chemist(&mut app);
        let intake = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::SupplyIntake),
                Transform::default(),
                Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id();
        let hold = |app: &mut App, item: Option<Container>| {
            let held = app.world_mut().spawn(HeldBy(chemist)).id();
            if let Some(container) = item {
                app.world_mut().entity_mut(held).insert(container);
            }
            held
        };

        // A wrench is not medicine.
        let tool = hold(&mut app, None);
        press_e(&mut app, client, intake);
        assert!(app.world().get::<Stored>(tool).is_none());
        app.world_mut().entity_mut(tool).despawn();
        control_request(
            &mut app,
            intake,
            (client, chemist),
            MachinePanelAction::Close,
        );
        app.update();

        for _ in 0..DONATION_BOX_CAPACITY {
            let bottle = hold(&mut app, Some(Container::new(ContainerKind::Bottle)));
            press_e(&mut app, client, intake);
            assert_eq!(app.world().get::<Stored>(bottle).map(|s| s.0), Some(intake));
        }
        let fifth = hold(&mut app, Some(Container::new(ContainerKind::Bottle)));
        press_e(&mut app, client, intake);
        assert!(
            app.world().get::<Stored>(fifth).is_none(),
            "a fifth bottle does not fit"
        );

        // Sent and not yet collected: even an empty box takes nothing.
        let loaded: Vec<Entity> = app
            .world_mut()
            .query::<(Entity, &Stored)>()
            .iter(app.world())
            .map(|(item, _)| item)
            .collect();
        for item in loaded {
            app.world_mut().entity_mut(item).despawn();
        }
        app.world_mut()
            .entity_mut(intake)
            .insert(DonationSealed(vec!["Kelotane".into()]));
        press_e(&mut app, client, intake);
        assert!(app.world().get::<Stored>(fifth).is_none());
        assert_eq!(app.world().get::<HeldBy>(fifth).map(|h| h.0), Some(chemist));
    }

    #[test]
    fn a_locker_only_hands_over_what_is_actually_in_it() {
        // Both ids come off the wire. Without the check a client could name any
        // entity in the world and have the server hand it over — including one
        // the other chemist is holding.
        let mut app = test_app();
        let (client, _) = chemist(&mut app);
        let (_, other) = chemist(&mut app);
        let locker = locker(&mut app);
        let elsewhere = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(other)))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: TakeRequested {
                visit: 0,
                machine: locker,
                item: elsewhere,
            },
        });
        app.update();

        assert_eq!(
            app.world().get::<HeldBy>(elsewhere).map(|held| held.0),
            Some(other),
            "it was never in the locker, so the locker cannot give it away"
        );
    }

    #[test]
    fn leaving_releases_a_machine_still_held_under_the_reference_book() {
        // Opening the book at a machine keeps the claim on purpose — a chemist
        // checking a recipe mid-batch has not walked away from the ChemMaster 5000 —
        // so every release path has to recognise that shape too. A bare
        // `UsingMachine` check here would leave the machine in use for the
        // rest of the shift the moment somebody closed out from the book.
        let mut app = test_app();
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ChemMaster5000),
                Transform::default(),
            ))
            .id();
        let (client, chemist) = chemist(&mut app);

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: InteractRequested { target: machine },
        });
        app.update();
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(chemist),
            "the claim has to exist before this test means anything"
        );

        // What pressing B at an open panel leaves behind.
        app.world_mut()
            .entity_mut(chemist)
            .insert(InteractionMode::ReadingBook(Some(machine)));
        let visit = app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .access
            .visit(chemist);
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: MachinePanelRequested {
                machine,
                visit,
                action: MachinePanelAction::Close,
            },
        });
        app.update();

        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            None,
            "the ChemMaster 5000 must not stay locked against the other chemist"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(chemist).unwrap(),
            InteractionMode::Roaming
        );
    }

    #[test]
    fn a_machine_can_only_be_claimed_by_one_chemist() {
        // The co-op invariant, checkable long before co-op exists.
        let mut app = test_app();
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ChemMaster5000),
                Transform::default(),
            ))
            .id();
        let (first_client, first) = chemist(&mut app);
        let (second_client, second) = chemist(&mut app);

        app.world_mut().write_message(FromClient {
            client_id: first_client,
            message: InteractRequested { target: machine },
        });
        app.update();

        app.world_mut().write_message(FromClient {
            client_id: second_client,
            message: InteractRequested { target: machine },
        });
        app.update();

        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(first),
            "the first chemist keeps the machine"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(second).unwrap(),
            InteractionMode::UsingMachine(machine),
            "the second chemist opens the panel as a viewer"
        );
        assert_eq!(
            app.world()
                .get::<Machine>(machine)
                .unwrap()
                .operator_turn(second),
            None
        );
    }

    #[test]
    fn four_clients_claim_both_core_lanes_without_stealing_each_others_panels() {
        let mut app = test_app();
        let machines: Vec<Entity> = [
            MachineKind::ChemMaster5000,
            MachineKind::ChemMaster5000,
            MachineKind::Packager,
            MachineKind::Packager,
        ]
        .into_iter()
        .map(|kind| {
            app.world_mut()
                .spawn((Machine::new(kind), Transform::default()))
                .id()
        })
        .collect();
        let chemists: Vec<(ClientId, Entity)> = (0..4).map(|_| chemist(&mut app)).collect();

        for ((client, _), machine) in chemists.iter().zip(machines.iter()) {
            press_e(&mut app, *client, *machine);
        }
        for ((_, player), machine) in chemists.iter().zip(machines.iter()) {
            assert_eq!(
                app.world().get::<Machine>(*machine).unwrap().in_use_by,
                Some(*player),
                "every physical lane machine should have its own claim"
            );
        }

        // Each operator attempts to take the next operator's station. Every
        // request is refused independently and their original panel remains.
        for index in 0..4 {
            let requester = chemists[index];
            let occupied = machines[(index + 1) % machines.len()];
            press_e(&mut app, requester.0, occupied);
        }
        for ((_, player), machine) in chemists.iter().zip(machines.iter()) {
            assert_eq!(
                app.world().get::<Machine>(*machine).unwrap().in_use_by,
                Some(*player)
            );
            assert_eq!(
                *app.world().get::<InteractionMode>(*player).unwrap(),
                InteractionMode::UsingMachine(*machine),
                "a refused claim must not close or redirect the operator's own panel"
            );
        }
    }

    #[test]
    fn a_viewer_can_load_and_take_a_beaker_without_getting_the_controls() {
        let mut app = test_app();
        let (owner_client, owner) = chemist(&mut app);
        let (loader_client, loader) = chemist(&mut app);
        let (other_client, other) = chemist(&mut app);
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Packager),
                ContainerSlot { offset: Vec3::ZERO },
                Transform::default(),
            ))
            .id();

        press_e(&mut app, owner_client, machine);
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(owner)
        );

        let beaker = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), HeldBy(loader)))
            .id();
        press_e(&mut app, loader_client, machine);
        press_e(&mut app, other_client, machine);
        assert!(app.world().get::<InSlot>(beaker).is_none());
        assert_eq!(
            *app.world().get::<InteractionMode>(loader).unwrap(),
            InteractionMode::UsingMachine(machine)
        );

        let visit = panel_visit(&app, machine, loader);
        app.world_mut().write_message(FromClient {
            client_id: loader_client,
            message: LoadRequested {
                visit,
                machine,
                item: beaker,
                slot: MachineSlot::A,
                from: CarrySlot::Hand(ActiveHand::default().0),
            },
        });
        app.update();

        assert_eq!(
            app.world().get::<InSlot>(beaker).map(|slot| slot.0),
            Some(machine),
            "the free physical slot remains collaborative while the panel is claimed"
        );
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(owner),
            "loading glassware must not change panel ownership"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(owner).unwrap(),
            InteractionMode::UsingMachine(machine)
        );
        let other_visit = panel_visit(&app, machine, other);
        for (client_id, visit) in [(other_client, other_visit), (loader_client, visit)] {
            app.world_mut().write_message(FromClient {
                client_id,
                message: EjectRequested {
                    visit,
                    machine,
                    item: beaker,
                    slot: MachineSlot::A,
                },
            });
        }
        app.update();
        assert_eq!(
            app.world().get::<InventorySlot>(beaker).unwrap().owner,
            other
        );
        assert!(app.world().get::<InSlot>(beaker).is_none());
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(owner)
        );
    }

    fn panel_visit(app: &App, machine: Entity, actor: Entity) -> u64 {
        app.world()
            .get::<Machine>(machine)
            .unwrap()
            .access
            .visit(actor)
            .unwrap()
    }

    fn control_request(
        app: &mut App,
        machine: Entity,
        (client_id, actor): (ClientId, Entity),
        action: MachinePanelAction,
    ) {
        let visit = Some(panel_visit(app, machine, actor));
        app.world_mut().write_message(FromClient {
            client_id,
            message: MachinePanelRequested {
                machine,
                visit,
                action,
            },
        });
    }

    #[test]
    fn four_chemists_take_turns_in_the_order_they_requested_control() {
        let mut app = test_app();
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ReactionChamber),
                Transform::default(),
                Thermostat::default(),
            ))
            .id();
        let [owner, first, middle, last] = std::array::from_fn(|_| chemist(&mut app));
        for (client, _) in [owner, middle, first, last] {
            press_e(&mut app, client, machine);
        }
        for actor in [first, middle, last, first] {
            control_request(&mut app, machine, actor, MachinePanelAction::Request);
        }
        let old_turn = app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .operator_turn(owner.1)
            .unwrap();
        let initial_target = app.world().get::<Thermostat>(machine).unwrap().target;
        app.world_mut().write_message(FromClient {
            client_id: middle.0,
            message: SetTargetTemperature {
                machine,
                turn: old_turn,
                target: Kelvin(390.0),
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<Thermostat>(machine).unwrap().target,
            initial_target
        );
        let state = app.world().get::<Machine>(machine).unwrap();
        assert_eq!(state.access.queue_position(first.1), Some(1));
        assert_eq!(state.access.queue_position(last.1), Some(3));

        control_request(&mut app, machine, middle, MachinePanelAction::Cancel);
        control_request(
            &mut app,
            machine,
            owner,
            MachinePanelAction::Release(old_turn),
        );
        app.update();
        let state = app.world().get::<Machine>(machine).unwrap();
        assert_eq!(state.in_use_by, Some(first.1));
        assert_eq!(state.access.queue_position(last.1), Some(1));
        assert!(state.access.visit(owner.1).is_some());

        app.world_mut()
            .entity_mut(first.1)
            .insert(InteractionMode::ReadingBook(Some(machine)));
        control_request(&mut app, machine, owner, MachinePanelAction::Request);
        control_request(&mut app, machine, first, MachinePanelAction::Close);
        app.update();
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            Some(last.1)
        );
        control_request(&mut app, machine, last, MachinePanelAction::Close);
        app.update();
        let new_turn = app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .operator_turn(owner.1)
            .unwrap();
        assert_ne!(new_turn, old_turn);
        app.world_mut().write_message(FromClient {
            client_id: owner.0,
            message: SetTargetTemperature {
                machine,
                turn: old_turn,
                target: Kelvin(390.0),
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<Thermostat>(machine).unwrap().target,
            initial_target
        );
        app.world_mut().write_message(FromClient {
            client_id: owner.0,
            message: SetTargetTemperature {
                machine,
                turn: new_turn,
                target: Kelvin(390.0),
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<Thermostat>(machine).unwrap().target,
            Kelvin(390.0)
        );
    }

    #[test]
    fn recovery_skips_a_disconnected_waiter_and_keeps_the_panel_open() {
        let mut app = test_app();
        let machine = app
            .world_mut()
            .spawn((Machine::new(MachineKind::Packager), Transform::default()))
            .id();
        let [owner, first, second] = std::array::from_fn(|_| chemist(&mut app));
        for (client, _) in [owner, first, second] {
            press_e(&mut app, client, machine);
        }
        control_request(&mut app, machine, first, MachinePanelAction::Request);
        control_request(&mut app, machine, second, MachinePanelAction::Request);
        app.world_mut()
            .get_mut::<Machine>(machine)
            .unwrap()
            .disabled_for = 1.0;
        app.update();
        assert_eq!(app.world().get::<Machine>(machine).unwrap().in_use_by, None);
        app.world_mut().entity_mut(first.1).remove::<Chemist>();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(2));
        app.update();
        let state = app.world().get::<Machine>(machine).unwrap();
        assert_eq!(state.in_use_by, Some(second.1));
        assert!(state.access.visit(owner.1).is_some());
        assert!(state.access.visit(first.1).is_none());
    }

    #[test]
    fn a_viewer_can_share_bottles_through_a_locker() {
        let mut app = test_app();
        let (owner_client, owner) = chemist(&mut app);
        let (viewer_client, viewer) = chemist(&mut app);
        let locker = locker(&mut app);
        for client in [owner_client, viewer_client] {
            press_e(&mut app, client, locker);
        }
        let from = CarrySlot::Pack(0);
        let bottle = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Bottle),
                InventorySlot {
                    owner: viewer,
                    slot: from,
                },
            ))
            .id();
        let aloe = produce(&app, "Aloe");
        let plant = app
            .world_mut()
            .spawn((Produce(aloe, CropQuality::Good), Stored(locker)))
            .id();
        let visit = panel_visit(&app, locker, viewer);
        app.world_mut().write_message(FromClient {
            client_id: viewer_client,
            message: LoadRequested {
                visit,
                machine: locker,
                item: bottle,
                slot: MachineSlot::A,
                from,
            },
        });
        app.update();
        assert_eq!(app.world().get::<Stored>(bottle).unwrap().0, locker);
        for item in [bottle, plant] {
            app.world_mut().write_message(FromClient {
                client_id: viewer_client,
                message: TakeRequested {
                    visit,
                    machine: locker,
                    item,
                },
            });
        }
        app.update();
        assert_eq!(
            app.world().get::<InventorySlot>(bottle).unwrap().owner,
            viewer
        );
        assert!(app.world().get::<Stored>(plant).is_some());
        assert_eq!(
            app.world().get::<Machine>(locker).unwrap().in_use_by,
            Some(owner)
        );
    }

    #[test]
    fn a_packager_helper_can_stage_the_next_beaker_and_collect_the_finished_package() {
        use crate::coop_signals::ContainerMoved;

        let mut app = test_app();
        app.add_message::<ToClients<ContainerMoved>>();
        let (operator_client, operator) = chemist(&mut app);
        let (helper_client, helper) = chemist(&mut app);
        let (bystander, _) = chemist(&mut app);
        let mut buffer = Solution::unbounded();
        let _ = buffer.add(reagent(&app, "water"), Units::whole(20));
        let packager = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Packager),
                Transform::default(),
                ContainerSlot { offset: Vec3::ZERO },
                ContainerSlotB { offset: Vec3::X },
                ContainerSlotC { offset: Vec3::Z },
                Buffer(buffer),
                ContainerStock::starting(),
            ))
            .id();
        let current = app
            .world_mut()
            .spawn((InSlot(packager), Container::new(ContainerKind::Beaker)))
            .id();
        for client in [operator_client, helper_client] {
            press_e(&mut app, client, packager);
        }
        let turn = app
            .world()
            .get::<Machine>(packager)
            .unwrap()
            .operator_turn(operator)
            .unwrap();
        let helper_visit = panel_visit(&app, packager, helper);
        let package = |app: &mut App, nonce| {
            app.world_mut().write_message(FromClient {
                client_id: operator_client,
                message: PackageRequested {
                    turn,
                    machine: packager,
                    kind: ContainerKind::Bottle,
                    label: None,
                    amount: Some(Units::whole(5)),
                    nonce,
                },
            });
            app.update();
        };
        package(&mut app, 1);
        assert!(app.world().get::<Filling>(packager).is_some());

        let from = CarrySlot::Pack(0);
        let staged = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InventorySlot {
                    owner: helper,
                    slot: from,
                },
            ))
            .id();
        app.world_mut().write_message(FromClient {
            client_id: helper_client,
            message: LoadRequested {
                visit: helper_visit,
                machine: packager,
                item: staged,
                slot: MachineSlot::B,
                from,
            },
        });
        app.update();
        assert_eq!(app.world().get::<InSlotB>(staged).unwrap().0, packager);
        assert_eq!(app.world().get::<InSlot>(current).unwrap().0, packager);
        let notices: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ToClients<ContainerMoved>>>()
            .drain()
            .collect();
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(
            |notice| matches!(notice.targets, SendTargets::Single(client) if client != bystander)
                && notice.message.actor == helper
                && notice.message.action == ContainerMove::Staged
        ));

        for client_id in [helper_client, operator_client] {
            app.world_mut().write_message(FromClient {
                client_id,
                message: packaging::UseStagedBeaker {
                    machine: packager,
                    staged,
                    current: Some(current),
                    turn,
                },
            });
            app.update();
            if client_id == helper_client {
                assert!(app.world().get::<InSlotB>(staged).is_some());
            }
        }
        assert_eq!(app.world().get::<InSlot>(staged).unwrap().0, packager);
        assert_eq!(app.world().get::<InSlotB>(current).unwrap().0, packager);
        app.world_mut()
            .get_mut::<Filling>(packager)
            .unwrap()
            .elapsed = FILL_SECONDS;
        app.update();
        let product = app
            .world_mut()
            .query::<(Entity, &InSlotC)>()
            .iter(app.world())
            .find_map(|(item, slot)| (slot.0 == packager).then_some(item))
            .unwrap();
        assert_eq!(
            app.world()
                .get::<Container>(product)
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(5)
        );
        package(&mut app, 2);
        assert!(app.world().get::<Filling>(packager).is_none());

        app.world_mut().write_message(FromClient {
            client_id: helper_client,
            message: EjectRequested {
                visit: helper_visit,
                machine: packager,
                item: product,
                slot: MachineSlot::C,
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<InventorySlot>(product).unwrap().owner,
            helper
        );
        assert!(app.world().get::<InSlotC>(product).is_none());
        package(&mut app, 3);
        assert!(app.world().get::<Filling>(packager).is_some());
    }

    #[test]
    fn remote_viewer_sees_live_contents_and_continues_the_same_batch_after_a_pass() {
        use bevy::state::app::StatesPlugin;
        use bevy_replicon::test_app::ServerTestAppExt;

        let mut server = test_app();
        let mut client = App::new();
        for peer in [&mut server, &mut client] {
            peer.add_plugins((
                MinimalPlugins,
                StatesPlugin,
                RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
            ))
            .replicate::<Machine>()
            .replicate::<Thermostat>()
            .replicate::<Container>()
            .replicate::<InSlot>()
            .replicate::<InventorySlot>()
            .add_mapped_client_message::<InteractRequested>(Channel::Ordered)
            .add_mapped_client_message::<MachinePanelRequested>(Channel::Ordered)
            .add_mapped_client_message::<SetTargetTemperature>(Channel::Ordered)
            .add_mapped_server_message::<MachineOpened>(Channel::Ordered)
            .add_server_message::<MachinePanelClosed>(Channel::Ordered);
            peer.finish();
        }
        server.connect_client(&mut client);
        let link = server
            .world_mut()
            .query_filtered::<Entity, With<ConnectedClient>>()
            .single(server.world())
            .unwrap();
        let trainee = server
            .world_mut()
            .spawn((
                Replicated,
                Chemist {
                    client: ClientId::Client(link),
                },
                Transform::from_translation(Vec3::Z),
                InteractionMode::Roaming,
            ))
            .id();
        let teacher = server
            .world_mut()
            .spawn((
                Replicated,
                Chemist {
                    client: ClientId::Server,
                },
                Transform::default(),
                InteractionMode::Roaming,
            ))
            .id();
        let chamber = server
            .world_mut()
            .spawn((
                Replicated,
                Machine::new(MachineKind::ReactionChamber),
                Thermostat::default(),
                Transform::default(),
            ))
            .id();
        let beaker = server
            .world_mut()
            .spawn((
                Replicated,
                Container::new(ContainerKind::Beaker),
                InSlot(chamber),
            ))
            .id();

        let settle = |server: &mut App, client: &mut App| {
            let mut opened = None;
            for _ in 0..4 {
                server.update();
                server.exchange_with_client(client);
                client.update();
                opened = client
                    .world_mut()
                    .resource_mut::<Messages<MachineOpened>>()
                    .drain()
                    .last()
                    .or(opened);
            }
            opened
        };
        press_e(&mut server, ClientId::Server, chamber);
        settle(&mut server, &mut client);
        let remote_chamber = client
            .world_mut()
            .query_filtered::<Entity, With<Machine>>()
            .single(client.world())
            .unwrap();
        client.world_mut().write_message(InteractRequested {
            target: remote_chamber,
        });
        let opened =
            settle(&mut server, &mut client).expect("the viewer receives the open-panel reply");
        assert_eq!(opened.machine, remote_chamber);
        let visit = panel_visit(&server, chamber, trainee);
        assert_eq!(opened.visit, Some(visit));
        assert_eq!(
            *server.world().get::<InteractionMode>(trainee).unwrap(),
            InteractionMode::UsingMachine(chamber)
        );
        let old_turn = server
            .world()
            .get::<Machine>(chamber)
            .unwrap()
            .operator_turn(teacher)
            .unwrap();

        let sample = reagent(&server, "water");
        let _ = server
            .world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .add(sample, Units::whole(12));
        client.world_mut().write_message(MachinePanelRequested {
            machine: remote_chamber,
            visit: Some(visit),
            action: MachinePanelAction::Request,
        });
        settle(&mut server, &mut client);
        let remote_beaker = client
            .world_mut()
            .query::<(&Container, &InSlot)>()
            .single(client.world())
            .unwrap();
        assert_eq!(remote_beaker.0.solution.volume_of(sample), Units::whole(12));
        assert_eq!(remote_beaker.1 .0, remote_chamber);
        assert_eq!(
            server
                .world()
                .get::<Machine>(chamber)
                .unwrap()
                .access
                .queue_position(trainee),
            Some(1)
        );

        control_request(
            &mut server,
            chamber,
            (ClientId::Server, teacher),
            MachinePanelAction::Release(old_turn),
        );
        settle(&mut server, &mut client);
        let state = client.world().get::<Machine>(remote_chamber).unwrap();
        let mapped_operator = state.in_use_by.unwrap();
        assert_eq!(state.access.visit(mapped_operator), Some(visit));
        let turn = state.operator_turn(mapped_operator).unwrap();
        client.world_mut().write_message(SetTargetTemperature {
            machine: remote_chamber,
            turn,
            target: Kelvin(365.0),
        });
        settle(&mut server, &mut client);
        assert_eq!(
            client
                .world()
                .get::<Thermostat>(remote_chamber)
                .unwrap()
                .target,
            Kelvin(365.0)
        );
        assert_eq!(
            server.world().get::<Machine>(chamber).unwrap().in_use_by,
            Some(trainee)
        );
        assert_eq!(server.world().get::<InSlot>(beaker).unwrap().0, chamber);
    }

    #[test]
    fn simultaneous_delivery_loads_reserve_three_slots_and_the_fourth_keeps_their_item() {
        let mut app = test_app();
        let window = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::DeliveryWindow),
                ContainerSlot {
                    offset: Vec3::X * -0.6,
                },
                ContainerSlotB { offset: Vec3::ZERO },
                ContainerSlotC {
                    offset: Vec3::X * 0.6,
                },
                Transform::default(),
            ))
            .id();
        let operators: Vec<_> = (0..4).map(|_| chemist(&mut app)).collect();
        let containers: Vec<_> = operators
            .iter()
            .map(|(_, player)| {
                app.world_mut()
                    .spawn((
                        Container::new(ContainerKind::Beaker),
                        HeldBy(*player),
                        InventorySlot {
                            owner: *player,
                            slot: CarrySlot::Hand(Hand::Right),
                        },
                    ))
                    .id()
            })
            .collect();
        for (client, _) in &operators {
            app.world_mut().write_message(FromClient {
                client_id: *client,
                message: InteractRequested { target: window },
            });
        }

        app.update();

        assert_eq!(app.world().get::<InSlot>(containers[0]).unwrap().0, window);
        assert_eq!(app.world().get::<InSlotB>(containers[1]).unwrap().0, window);
        assert_eq!(app.world().get::<InSlotC>(containers[2]).unwrap().0, window);
        assert_eq!(
            app.world().get::<HeldBy>(containers[3]).map(|held| held.0),
            Some(operators[3].1),
            "a full tray must not steal or drop the fourth chemist's container"
        );
        assert_eq!(
            *app.world().get::<InteractionMode>(operators[3].1).unwrap(),
            InteractionMode::UsingMachine(window),
            "the fourth chemist should see the visibly full panel"
        );
    }

    #[test]
    fn chemically_incapacitated_clients_cannot_operate_or_take_from_machines() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Locker),
                Transform::default(),
                Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id();
        let stored = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), Stored(machine)))
            .id();
        let mut blood = crate::body::Bloodstream::default();
        blood.0.add_status(chem_sim::StatusKind::Sedated, 20.0, 2.0);
        app.world_mut()
            .entity_mut(player)
            .insert((crate::body::Body::default(), blood));

        press_e(&mut app, client, machine);
        assert_eq!(
            app.world().get::<Machine>(machine).unwrap().in_use_by,
            None,
            "sedation must be enforced by the authority, not only by local input"
        );

        // Forge the claim too: `handle_take` must independently enforce the
        // condition rather than relying on the panel-open path.
        app.world_mut()
            .get_mut::<Machine>(machine)
            .unwrap()
            .in_use_by = Some(player);
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: TakeRequested {
                visit: 0,
                machine,
                item: stored,
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<Stored>(stored).map(|stored| stored.0),
            Some(machine),
            "an incapacitated forged request cannot remove stored equipment"
        );
    }

    // -----------------------------------------------------------------------
    // Reaction chamber
    // -----------------------------------------------------------------------

    /// A chamber with a beaker in the slot, dialled to `target`.
    fn chamber(app: &mut App, target: f32, powered: bool, contents: &[(&str, i32)]) -> Entity {
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ReactionChamber),
                Thermostat {
                    target: Kelvin(target),
                    powered,
                },
                Transform::default(),
            ))
            .id();

        let ids: Vec<(ReagentId, i32)> = contents
            .iter()
            .map(|(key, amount)| (reagent(app, key), *amount))
            .collect();
        let mut container = Container::new(ContainerKind::Beaker);
        for (id, amount) in ids {
            let overflow = container.solution.add(id, Units::whole(amount));
            assert!(overflow.is_zero(), "the test beaker overflowed");
        }
        app.world_mut().spawn((container, InSlot(machine)));
        machine
    }

    #[test]
    fn a_target_request_is_clamped_to_the_dial_range() {
        // The slider already clamps client-side, but a request is trusted
        // input from the network — the server has to hold the same line
        // rather than merely suggesting it, same as the locked-reagent check
        // on dispensing.
        let mut app = test_app();
        let machine = chamber(&mut app, 293.0, false, &[]);

        for (requested, expected) in [(50.0, TEMPERATURE_MIN), (9000.0, TEMPERATURE_MAX)] {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: SetTargetTemperature {
                    turn: 0,
                    machine,
                    target: Kelvin(requested),
                },
            });
            app.update();

            assert_eq!(
                app.world().get::<Thermostat>(machine).unwrap().target,
                Kelvin(expected),
                "a target of {requested}K should clamp to {expected}K"
            );
        }
    }

    /// Runs `seconds` of game time in one-tenth-second frames.
    fn run_for(app: &mut App, seconds: f32) {
        let frames = (seconds / 0.1).round() as u32;
        for _ in 0..frames {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
        }
    }

    /// Takes every `ReactionsFired` written so far.
    ///
    /// Drains rather than reads, so it can be called every frame without
    /// double-counting — `Messages` keeps two frames' worth, so a plain cursor
    /// read per frame would see each report twice.
    fn drain_fired(app: &mut App) -> Vec<ReactionsFired> {
        app.world_mut()
            .resource_mut::<Messages<ReactionsFired>>()
            .drain()
            .collect()
    }

    /// The same, as recipe names.
    fn drain_reported(app: &mut App) -> Vec<String> {
        let fired = drain_fired(app);
        let db = app.world().resource::<ChemDb>();
        fired
            .iter()
            .flat_map(|event| event.reactions.iter())
            .map(|id| db.reactions.get(*id).key.clone())
            .collect()
    }

    /// A loose beaker holding whole units of each named reagent, with nothing
    /// reacted yet — the state `tick_reactions` is meant to pick up.
    fn loose_beaker(app: &mut App, contents: &[(&str, i32)]) -> Entity {
        let mut container = Container::new(ContainerKind::LargeBeaker);
        for (key, amount) in contents {
            let reagent = reagent(app, key);
            let overflow = container.solution.add(reagent, Units::whole(*amount));
            assert!(overflow.is_zero(), "the test beaker overflowed");
        }
        app.world_mut().spawn(container).id()
    }

    fn reaction_id(app: &App, key: &str) -> chem_sim::ReactionId {
        app.world()
            .resource::<ChemDb>()
            .reactions
            .find(key)
            .expect("the recipe should exist")
            .id
    }

    /// Every report written across `seconds` of game time, plus anything
    /// already pending when the run started.
    fn fired_over(app: &mut App, seconds: f32) -> Vec<ReactionsFired> {
        let mut reports = drain_fired(app);
        let frames = (seconds / 0.1).round() as u32;
        for _ in 0..frames {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            reports.extend(drain_fired(app));
        }
        reports
    }

    /// Every recipe reported across `seconds` of game time, plus anything
    /// already pending when the run started.
    ///
    /// Collected as it goes rather than read at the end, because a rated
    /// reaction reports when its batch *finishes* — seconds after the pour
    /// that started it, and long after the instant half of the same chain has
    /// been reported and aged out of the message buffer.
    fn reactions_over(app: &mut App, seconds: f32) -> Vec<String> {
        let mut names = drain_reported(app);
        let frames = (seconds / 0.1).round() as u32;
        for _ in 0..frames {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            names.extend(drain_reported(app));
        }
        names
    }

    fn slot_temperature(app: &mut App, machine: Entity) -> Kelvin {
        slot_contents(app, machine).temperature
    }

    /// Puts the loaded beaker at `kelvin` without waiting for the chamber.
    fn preheat_slot(app: &mut App, machine: Entity, kelvin: f32) {
        let mut query = app.world_mut().query::<(&mut Container, &InSlot)>();
        let (mut container, _) = query
            .iter_mut(app.world_mut())
            .find(|(_, slot)| slot.0 == machine)
            .expect("a container should be loaded");
        container.solution.temperature = Kelvin(kelvin);
    }

    #[test]
    fn a_powered_chamber_heats_its_beaker_and_settles_on_the_target() {
        let mut app = test_app();
        let machine = chamber(&mut app, 400.0, true, &[("water", 20)]);

        run_for(&mut app, 2.0);
        let partway = slot_temperature(&mut app, machine);
        assert!(
            partway.0 > 293.15 && partway.0 < 400.0,
            "it should be on its way, not there yet: {partway}"
        );

        // Closing the last fraction of a kelvin is the slow part of an
        // exponential approach — a full settle takes around forty seconds at
        // `CHAMBER_RATE`, which is deliberate: the chamber is meant to be
        // watched, not waited on once.
        run_for(&mut app, 60.0);
        assert_eq!(
            slot_temperature(&mut app, machine),
            Kelvin(400.0),
            "and it should stop exactly on the dial rather than creep at it"
        );
    }

    #[test]
    fn an_unpowered_chamber_heats_nothing() {
        let mut app = test_app();
        let machine = chamber(&mut app, 500.0, false, &[("water", 20)]);

        run_for(&mut app, 5.0);

        assert_eq!(
            slot_temperature(&mut app, machine),
            Kelvin::AMBIENT,
            "the dial is set but the switch is off"
        );
    }

    #[test]
    fn overclock_raises_the_effective_chamber_rate_while_active() {
        assert_eq!(effective_chamber_rate(None), CHAMBER_RATE);
        let boosted = Overclocked {
            multiplier: OVERCLOCK_MULTIPLIER,
            remaining: 5.0,
        };
        assert_eq!(
            effective_chamber_rate(Some(&boosted)),
            CHAMBER_RATE * OVERCLOCK_MULTIPLIER
        );
    }

    #[test]
    fn an_overclocked_chamber_reaches_its_target_faster() {
        let mut plain = test_app();
        let plain_machine = chamber(&mut plain, 400.0, true, &[("water", 20)]);
        run_for(&mut plain, 2.0);
        let plain_temp = slot_temperature(&mut plain, plain_machine);

        let mut boosted = test_app();
        let boosted_machine = chamber(&mut boosted, 400.0, true, &[("water", 20)]);
        boosted
            .world_mut()
            .entity_mut(boosted_machine)
            .insert(Overclocked {
                multiplier: OVERCLOCK_MULTIPLIER,
                remaining: 60.0,
            });
        run_for(&mut boosted, 2.0);
        let boosted_temp = slot_temperature(&mut boosted, boosted_machine);

        assert!(
            boosted_temp.0 > plain_temp.0,
            "an overclocked chamber ({boosted_temp}) should heat faster than \
             a plain one ({plain_temp}) over the same real time"
        );
    }

    #[test]
    fn tick_overclock_expires_and_falls_back_to_base_rate() {
        let mut app = test_app();
        let machine = chamber(&mut app, 400.0, true, &[("water", 20)]);
        app.world_mut().entity_mut(machine).insert(Overclocked {
            multiplier: OVERCLOCK_MULTIPLIER,
            remaining: 1.0,
        });

        run_for(&mut app, 2.0);

        assert!(
            app.world().get::<Overclocked>(machine).is_none(),
            "the boost should have expired and been removed"
        );
    }

    #[test]
    fn overclock_use_is_refused_against_anything_that_is_not_a_reaction_chamber() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        let mixer = app
            .world_mut()
            .spawn(Machine::new(MachineKind::Packager))
            .id();
        let tool = app
            .world_mut()
            .spawn((
                Overclock { charges: 2 },
                HeldBy(player),
                InventorySlot {
                    owner: player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(mixer),
                point: None,
            },
        });
        app.update();

        assert_eq!(
            app.world().get::<Overclock>(tool).unwrap().charges,
            2,
            "no charge should be spent against a non-chamber target"
        );
        assert!(app.world().get::<Overclocked>(mixer).is_none());
    }

    #[test]
    fn overclock_use_consumes_exactly_one_charge() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        let machine = chamber(&mut app, 400.0, false, &[]);
        let tool = app
            .world_mut()
            .spawn((
                Overclock { charges: 2 },
                HeldBy(player),
                InventorySlot {
                    owner: player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: client,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(machine),
                point: None,
            },
        });
        app.update();

        assert_eq!(app.world().get::<Overclock>(tool).unwrap().charges, 1);
        assert!(app.world().get::<Overclocked>(machine).is_some());
    }

    #[test]
    fn an_empty_chamber_is_a_no_op() {
        let mut app = test_app();
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ReactionChamber),
                Thermostat {
                    target: Kelvin(500.0),
                    powered: true,
                },
                Transform::default(),
            ))
            .id();

        // Nothing loaded. The assertion is that this runs at all: an empty slot
        // is the normal state of the machine between batches, and a chamber
        // that panicked on it would take the whole shift with it.
        run_for(&mut app, 5.0);

        let mut slots = app.world_mut().query::<&InSlot>();
        assert_eq!(
            slots.iter(app.world()).count(),
            0,
            "and heating an empty chamber must not conjure a container"
        );
        assert!(app.world().get::<Thermostat>(machine).unwrap().powered);
    }

    #[test]
    fn a_beaker_out_of_the_chamber_cools_back_to_the_room() {
        let mut app = test_app();
        let machine = chamber(&mut app, 450.0, true, &[("water", 20)]);
        run_for(&mut app, 60.0);
        assert_eq!(slot_temperature(&mut app, machine), Kelvin(450.0));

        // Switch off: the beaker is now just a hot beaker on a bench.
        app.world_mut()
            .get_mut::<Thermostat>(machine)
            .unwrap()
            .powered = false;
        run_for(&mut app, 10.0);

        let cooling = slot_temperature(&mut app, machine);
        assert!(
            cooling.0 < 450.0,
            "it should be losing heat to the room: {cooling}"
        );
        assert!(
            cooling.0 > Kelvin::AMBIENT.0,
            "but slowly enough to still be worth carrying somewhere: {cooling}"
        );
    }

    #[test]
    fn crossing_a_recipes_minimum_temperature_is_what_fires_it() {
        // The point of the whole machine: no gating code anywhere in the game
        // layer. `Container::mutate` resolves on every change, and
        // `Reaction::max_scale` has always checked `min_temp`.
        let data = ChemData::from_ron(
            r#"[
                (id: "cold", name: "Cold", color: (0.2, 0.4, 0.9), dispensable: true),
                (id: "hot",  name: "Hot",  color: (0.9, 0.4, 0.2)),
            ]"#,
            r#"[
                (id: "bake", reactants: [("cold", 1)], products: [("hot", 1)],
                 min_temp: Some((380.0)), hints: ["Needs heat."]),
            ]"#,
        )
        .expect("fixture chemistry should load");

        let mut app = test_app();
        app.insert_resource(ChemDb(data));

        let machine = chamber(&mut app, 400.0, true, &[("cold", 20)]);
        let hot = reagent(&app, "hot");

        run_for(&mut app, 0.5);
        assert_eq!(
            slot_contents(&mut app, machine).volume_of(hot),
            Units::ZERO,
            "still too cold"
        );

        run_for(&mut app, 20.0);
        assert_eq!(
            slot_contents(&mut app, machine).volume_of(hot),
            Units::whole(20),
            "and it fires the moment the chamber carries it over the line"
        );
    }

    /// Reagents added to a beaker that is *already* too hot.
    ///
    /// This is the only way a chamber can overheat something, and the reason is
    /// worth writing down: the resolver is instant, so a reaction fires the
    /// moment the rising temperature crosses its `min_temp` — hundreds of
    /// degrees before the chamber reaches its overheat threshold. Heating a
    /// loaded beaker slowly can therefore never spoil it. What spoils a batch
    /// is putting the reagents into a chamber somebody already left running,
    /// or a reaction exothermic enough to cook itself (covered in
    /// `crates/chem_sim/tests/reactions.rs`).
    #[test]
    fn reagents_dropped_into_an_already_hot_chamber_waste_the_batch() {
        let data = ChemData::from_ron(
            r#"[
                (id: "cold", name: "Cold", color: (0.2, 0.4, 0.9), dispensable: true),
                (id: "hot",  name: "Hot",  color: (0.9, 0.4, 0.2)),
            ]"#,
            r#"[
                (id: "bake", reactants: [("cold", 1)], products: [("hot", 1)],
                 min_temp: Some((380.0)), overheat_temp: Some((420.0)),
                 overheat: ReducedYield(over: 60.0), hints: ["Needs heat."]),
            ]"#,
        )
        .expect("fixture chemistry should load");

        let mut app = test_app();
        app.insert_resource(ChemDb(data));

        let machine = chamber(&mut app, 450.0, true, &[("cold", 20)]);
        // Already at 440K when the reagents are in it: hot enough to run the
        // recipe, and 20K past the point where it starts going wrong. Nothing
        // has resolved yet, because nothing has changed the solution.
        preheat_slot(&mut app, machine, 440.0);

        // One frame of the chamber nudging the temperature is enough to trigger
        // the resolve, and it resolves hot.
        run_for(&mut app, 0.2);

        let made = slot_contents(&mut app, machine).volume_of(reagent(&app, "hot"));
        assert!(
            made.is_positive() && made < Units::whole(20),
            "past the threshold the yield should fall short, got {made} from 20u"
        );
        assert_eq!(
            slot_contents(&mut app, machine).volume_of(reagent(&app, "cold")),
            Units::ZERO,
            "and the reactants go in full regardless — that is what overheating costs"
        );
    }

    #[test]
    fn package_requests_round_trip_on_the_actual_wire() {
        let mut world = World::new();
        let machine = world.spawn_empty().id();
        let remote_machine = world.spawn_empty().id();
        for label in [
            None,
            Some(String::new()),
            Some("Purified water — sûrement!".into()),
            Some("x".repeat(crate::labels::MAX_LABEL)),
        ] {
            let request = PackageRequested {
                turn: 0,
                machine,
                kind: ContainerKind::ChemicalCharge10,
                label: label.clone(),
                amount: Some(Units::whole(12)),
                nonce: u64::MAX - 1,
            };
            let bytes = postcard::to_allocvec(&request).unwrap();
            let mut decoded: PackageRequested = postcard::from_bytes(&bytes).unwrap();
            assert_eq!(decoded.machine, machine);
            assert_eq!(decoded.kind, ContainerKind::ChemicalCharge10);
            assert_eq!(decoded.label, label);
            assert_eq!(decoded.amount, Some(Units::whole(12)));
            assert_eq!(decoded.nonce, u64::MAX - 1);
            decoded.map_entities(&mut (machine, remote_machine));
            assert_eq!(decoded.machine, remote_machine);
            assert_eq!(decoded.label, label);
        }
    }

    /// Falsified by an all-or-nothing fill: the chemist's amount goes in, the
    /// rest stays in the vessel, an overlarge ask stops at the form's
    /// capacity, and an ask for nothing is refused.
    #[test]
    fn a_package_takes_the_amount_asked_for_up_to_its_capacity() {
        let mut app = test_app();
        let (client, machine) = claimed_packager(&mut app);
        let water = reagent(&app, "water");
        let _ = vessel_mut(&mut app, machine)
            .0
            .add(water, Units::whole(100));
        for (nonce, amount) in [
            (1, Some(Units::whole(12))),
            (2, Some(Units::whole(500))),
            (3, Some(Units::ZERO)),
        ] {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: PackageRequested {
                    turn: 0,
                    machine,
                    kind: ContainerKind::Bottle,
                    label: None,
                    amount,
                    nonce,
                },
            });
            app.update();
            run_fills(&mut app);
        }
        let mut filled: Vec<_> = packages(&mut app)
            .iter()
            .map(|package| package.solution.total_volume())
            .collect();
        filled.sort();
        assert_eq!(
            filled,
            [Units::whole(12), ContainerKind::Bottle.capacity()],
            "12u as asked, then a full bottle; nothing for a zero ask"
        );
        assert_eq!(
            vessel_mut(&mut app, machine).0.total_volume(),
            Units::whole(100) - Units::whole(12) - ContainerKind::Bottle.capacity()
        );
    }

    #[test]
    fn packaged_forms_keep_their_real_capacity_after_refilling() {
        for kind in [
            ContainerKind::Bottle,
            ContainerKind::Pill,
            ContainerKind::Syringe,
        ] {
            let mut app = test_app();
            let (client, machine) = claimed_packager(&mut app);
            let water = reagent(&app, "water");
            let _ = vessel_mut(&mut app, machine)
                .0
                .add(water, Units::whole(100));
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: PackageRequested {
                    turn: 0,
                    machine,
                    kind,
                    label: None,
                    amount: None,
                    nonce: 1,
                },
            });
            app.update();
            run_fills(&mut app);
            let item = app
                .world_mut()
                .query::<(Entity, &Container)>()
                .iter(app.world())
                .find(|(_, c)| c.kind == kind)
                .unwrap()
                .0;
            let mut packaged = app.world_mut().get_mut::<Container>(item).unwrap();
            assert_eq!(
                packaged.solution.max_volume(),
                kind.capacity(),
                "a packaged {kind:?} must not become an unbounded solution"
            );
            assert_eq!(packaged.solution.total_volume(), kind.capacity());
            assert_eq!(
                packaged.solution.add(water, Units::whole(10)),
                Units::whole(10),
                "refilling a full package must reject overflow"
            );
        }
    }

    /// A package must take a *free* place. Both hands full means it goes to
    /// the backpack rather than displacing something the chemist was already
    /// carrying.
    #[test]
    fn packaging_into_full_hands_uses_the_backpack() {
        let mut app = test_app();
        let (client, machine) = claimed_packager(&mut app);
        let player = app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .in_use_by
            .unwrap();
        let existing: Vec<_> = Hand::ALL
            .into_iter()
            .map(|hand| {
                app.world_mut()
                    .spawn((
                        Container::new(ContainerKind::Beaker),
                        InventorySlot {
                            owner: player,
                            slot: CarrySlot::Hand(hand),
                        },
                        HeldBy(player),
                    ))
                    .id()
            })
            .collect();
        let water = reagent(&app, "water");
        let _ = vessel_mut(&mut app, machine).0.add(water, Units::whole(30));
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: PackageRequested {
                turn: 0,
                machine,
                kind: ContainerKind::Bottle,
                label: None,
                amount: None,
                nonce: 1,
            },
        });
        app.update();
        run_fills(&mut app);

        let mut held: Vec<_> = app
            .world_mut()
            .query::<(Entity, &HeldBy)>()
            .iter(app.world())
            .filter(|(_, h)| h.0 == player)
            .map(|(e, _)| e)
            .collect();
        held.sort();
        let mut expected = existing.clone();
        expected.sort();
        assert_eq!(
            held, expected,
            "the two beakers already in hand keep their hands"
        );

        let package = app
            .world_mut()
            .query::<(Entity, &Container)>()
            .iter(app.world())
            .find(|(_, c)| c.kind == ContainerKind::Bottle)
            .unwrap()
            .0;
        assert_eq!(
            app.world().get::<InventorySlot>(package).map(|s| s.slot),
            Some(CarrySlot::Pack(0)),
            "the new bottle goes into the pack, not into an occupied hand"
        );
        assert!(
            crate::inspection::loaded_by(
                app.world().get::<crate::containers::LoadedBy>(package),
                Some(player)
            ),
            "the packager knows what they bottled"
        );
    }

    #[test]
    fn forged_package_requests_cannot_drain_stock_or_poison_the_owner_nonce() {
        let mut app = test_app();
        let (owner, machine) = claimed_packager(&mut app);
        let (stranger, _) = chemist(&mut app);
        let water = reagent(&app, "water");
        let _ = vessel_mut(&mut app, machine).0.add(water, Units::whole(60));
        app.world_mut().write_message(FromClient {
            client_id: stranger,
            message: PackageRequested {
                turn: 0,
                machine,
                kind: ContainerKind::Bottle,
                label: Some("Forged".into()),
                amount: None,
                nonce: u64::MAX,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: owner,
            message: PackageRequested {
                turn: 0,
                machine,
                kind: ContainerKind::Bottle,
                label: None,
                amount: None,
                nonce: 1,
            },
        });
        app.update();
        run_fills(&mut app);
        let products: Vec<_> = app
            .world_mut()
            .query::<(&Container, &crate::labels::Label)>()
            .iter(app.world())
            .filter(|(c, _)| c.kind == ContainerKind::Bottle)
            .collect();
        assert_eq!(products.len(), 1);
        assert_eq!(products[0].1 .0, "Water");
        assert_eq!(
            app.world().get::<Buffer>(machine).unwrap().0.total_volume(),
            Units::whole(30)
        );
    }

    #[test]
    fn labeled_packages_use_inventory_then_drop_and_duplicate_requests_are_ignored() {
        // Empty, one hand gone, and every one of the six places full — the
        // last is what forces the package onto the floor.
        for occupied in [0, 1, 6] {
            let mut app = test_app();
            let (client, machine) = claimed_packager(&mut app);
            let player = app
                .world()
                .get::<Machine>(machine)
                .unwrap()
                .in_use_by
                .unwrap();
            let mut carried = None;
            for (index, slot) in crate::containers::all_carry_slots()
                .take(occupied as usize)
                .enumerate()
            {
                let e = app
                    .world_mut()
                    .spawn(InventorySlot {
                        owner: player,
                        slot,
                    })
                    .id();
                if slot.is_hand() {
                    app.world_mut().entity_mut(e).insert(HeldBy(player));
                }
                if index == 0 {
                    carried = Some(e);
                }
            }
            let water = reagent(&app, "water");
            let ethanol = reagent(&app, "ethanol");
            let mut stock = Solution::new(Units::whole(300));
            let _ = stock.add_profiled(water, Units::whole(24), 0.8, 6.5);
            let _ = stock.add_profiled(ethanol, Units::whole(6), 0.6, 7.5);
            vessel_mut(&mut app, machine).0 = stock;
            let request = PackageRequested {
                turn: 0,
                machine,
                kind: ContainerKind::Pill,
                label: Some("Just water".into()),
                amount: None,
                nonce: 1,
            };
            for _ in 0..2 {
                app.world_mut().write_message(FromClient {
                    client_id: client,
                    message: request.clone(),
                });
            }
            app.update();
            run_fills(&mut app);
            let packages: Vec<_> = app
                .world_mut()
                .query::<(Entity, &Container, &crate::labels::Label)>()
                .iter(app.world())
                .filter(|(_, c, _)| c.kind == ContainerKind::Pill)
                .map(|(e, _, l)| (e, l.0.clone()))
                .collect();
            assert_eq!(packages.len(), 1);
            let (item, label) = &packages[0];
            assert_eq!(label, "Just water");
            let contents = &app.world().get::<Container>(*item).unwrap().solution;
            assert_eq!(contents.volume_of(water), Units::whole(16));
            assert_eq!(contents.volume_of(ethanol), Units::whole(4));
            assert!((contents.purity_of(water) - 0.8).abs() < 0.0001);
            assert_eq!(
                app.world().get::<Buffer>(machine).unwrap().0.total_volume(),
                Units::whole(10)
            );
            match occupied {
                0 => assert_eq!(app.world().get::<HeldBy>(*item).unwrap().0, player),
                1 => {
                    // The left hand was taken above, so the package takes the
                    // right — still a hand, so still held.
                    assert_eq!(
                        app.world().get::<InventorySlot>(*item).unwrap().slot,
                        CarrySlot::Hand(Hand::Right),
                    );
                    assert_eq!(app.world().get::<HeldBy>(*item).unwrap().0, player);
                }
                _ => {
                    assert!(app.world().get::<InventorySlot>(*item).is_none());
                    assert!(app.world().get::<HeldBy>(*item).is_none());
                    assert!(app.world().get::<Transform>(*item).is_some());
                }
            }
            if let Some(old) = carried {
                assert_eq!(app.world().get::<HeldBy>(old).unwrap().0, player);
            }
        }
    }

    #[test]
    fn packaging_defaults_include_every_chemical_and_reject_retired_paper() {
        let mut app = test_app();
        let (client, machine) = claimed_packager(&mut app);
        let water = reagent(&app, "water");
        let ethanol = reagent(&app, "ethanol");
        {
            let mut vessel = vessel_mut(&mut app, machine);
            let _ = vessel.0.add(water, Units::whole(25));
            let _ = vessel.0.add(ethanol, Units::whole(5));
        }
        for (nonce, kind) in [(1, ContainerKind::Bottle), (2, ContainerKind::PhPaper)] {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: PackageRequested {
                    turn: 0,
                    machine,
                    kind,
                    label: None,
                    amount: None,
                    nonce,
                },
            });
            app.update();
        }
        run_fills(&mut app);
        let items: Vec<_> = app
            .world_mut()
            .query::<(&Container, Option<&crate::labels::Label>)>()
            .iter(app.world())
            .map(|(c, l)| (c.kind, l.map(|l| l.0.clone())))
            .collect();
        let label = items
            .iter()
            .find(|(k, _)| *k == ContainerKind::Bottle)
            .unwrap()
            .1
            .as_ref()
            .unwrap();
        assert!(label.contains("Water") && label.contains("Ethanol"));
        assert!(items.iter().all(|(k, _)| !k.is_ph_paper()));
    }

    // -- Right click: the active hand's item on the other hand's -------------

    /// A chemist with something in each hand, `active` naming which one acts.
    ///
    /// Returns the two items in `(active, other)` order — the order
    /// `handle_combine_hands` reads them in, so a test never has to work out
    /// which entity ended up where.
    fn both_hands(
        app: &mut App,
        active: Hand,
        active_item: (ContainerKind, &[(&str, i32)]),
        other_item: (ContainerKind, &[(&str, i32)]),
    ) -> (ClientId, Entity, Entity, Entity) {
        let (client, player) = chemist(app);
        app.world_mut().entity_mut(player).insert((
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand(active),
        ));
        let mut spawn = |(kind, contents): (ContainerKind, &[(&str, i32)]), hand| {
            let mut container = Container::new(kind);
            for (key, amount) in contents {
                let id = app.world().resource::<ChemDb>().reagent(key);
                let _ = container.solution.add(id, Units::whole(*amount));
            }
            app.world_mut()
                .spawn((
                    container,
                    HeldBy(player),
                    InventorySlot {
                        owner: player,
                        slot: CarrySlot::Hand(hand),
                    },
                ))
                .id()
        };
        let tool = spawn(active_item, active);
        let other = spawn(other_item, active.other());
        (client, player, tool, other)
    }

    fn combine(app: &mut App, client: ClientId) {
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: CombineHandsRequested,
        });
        app.update();
    }

    fn volume_of(app: &App, container: Entity, key: &str) -> Units {
        let id = app.world().resource::<ChemDb>().reagent(key);
        app.world()
            .get::<Container>(container)
            .unwrap()
            .solution
            .volume_of(id)
    }

    #[test]
    fn a_syringe_draws_from_the_container_in_the_other_hand() {
        let mut app = test_app();
        let (client, _, syringe, beaker) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Syringe, &[]),
            (ContainerKind::Beaker, &[("water", 30)]),
        );

        combine(&mut app, client);

        assert_eq!(
            volume_of(&app, syringe, "water"),
            Units::whole(15),
            "the syringe fills to its capacity and no further"
        );
        assert_eq!(volume_of(&app, beaker, "water"), Units::whole(15));
    }

    #[test]
    fn the_syringe_may_be_the_off_hand() {
        // Which hand is active picks the *tool*, not which item is the needle:
        // holding the beaker actively and filling it from the syringe is the
        // same operation read backwards, and a player should not have to
        // remember which way round they picked the two up.
        let mut app = test_app();
        let (client, _, _beaker, syringe) = both_hands(
            &mut app,
            Hand::Left,
            (ContainerKind::Beaker, &[("water", 30)]),
            (ContainerKind::Syringe, &[]),
        );

        combine(&mut app, client);

        assert_eq!(volume_of(&app, syringe, "water"), Units::whole(15));
    }

    #[test]
    fn a_sprayer_loads_from_the_liquid_in_the_other_hand_either_way_round() {
        for (active, gun_active) in [(Hand::Right, false), (Hand::Left, true)] {
            let mut app = test_app();
            let beaker = (ContainerKind::LargeBeaker, &[("water", 60)][..]);
            let gun = (ContainerKind::WaterGun, &[][..]);
            let (client, _, tool, other) = if gun_active {
                both_hands(&mut app, active, gun, beaker)
            } else {
                both_hands(&mut app, active, beaker, gun)
            };
            let (gun, beaker) = if gun_active {
                (tool, other)
            } else {
                (other, tool)
            };

            combine(&mut app, client);

            assert_eq!(
                volume_of(&app, gun, "water"),
                Units::whole(45),
                "fills to capacity"
            );
            assert_eq!(volume_of(&app, beaker, "water"), Units::whole(15));
        }
    }

    #[test]
    fn two_beakers_agitate_in_the_hands_and_finish() {
        // The same recipe the Mixing Chamber makes, made without walking to
        // one. `AgitationRun` rides on the chemist; `tick_reactions` does not
        // know or care that it is not a machine.
        let mut app = test_app();
        let (client, player, source, destination) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Beaker, &[("inaprovaline", 5)]),
            (ContainerKind::Beaker, &[("carbon", 5)]),
        );

        combine(&mut app, client);
        assert!(
            app.world().get::<AgitationRun>(player).is_some(),
            "the run belongs to the chemist, not to any machine"
        );

        run_for(&mut app, 8.0);

        assert!(app.world().get::<AgitationRun>(player).is_none());
        assert_eq!(
            volume_of(&app, destination, "bicaridine"),
            Units::whole(10),
            "the off hand ends up holding the batch"
        );
        assert!(app
            .world()
            .get::<Container>(source)
            .unwrap()
            .solution
            .is_empty());
    }

    #[test]
    fn ordinary_hand_pouring_transfers_without_starting_agitation() {
        // The provenance rule is the whole point of an agitated recipe. Two
        // beakers that make nothing when combined must not start a run, or
        // right click becomes a way to launder any mixture into a staged one.
        let mut app = test_app();
        let (client, player, _, other) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Beaker, &[("water", 5)]),
            (ContainerKind::Beaker, &[("water", 5)]),
        );

        combine(&mut app, client);

        assert!(
            app.world().get::<AgitationRun>(player).is_none(),
            "no agitated recipe is prepared, so nothing starts"
        );
        assert_eq!(
            volume_of(&app, other, "water"),
            Units::whole(10),
            "ordinary liquids transfer without requiring an agitation recipe"
        );
    }

    #[test]
    fn hand_pouring_emits_explosive_reactions_at_the_receiving_beaker() {
        let mut app = test_app();
        let (client, player, source, destination) = both_hands(
            &mut app,
            Hand::Left,
            (ContainerKind::Beaker, &[("penthrite", 5)]),
            (ContainerKind::Beaker, &[("epinephrine", 5)]),
        );
        combine(&mut app, client);
        assert_eq!(volume_of(&app, source, "penthrite"), Units::ZERO);
        assert!(app.world().get::<AgitationRun>(player).is_none());
        let reports = app.world().resource::<Messages<ReactionsFired>>();
        let mut cursor = reports.get_cursor();
        assert!(
            cursor.read(reports).any(|report| {
                report.container == destination && report.effects.iter().any(|effect|
                matches!(effect, chem_sim::ReactionEffect::Explosion(power) if *power > 0.0))
            }),
            "the hazard system must receive the explosive reaction"
        );
        assert!(volume_of(&app, destination, "ash").is_positive());
    }

    #[test]
    fn hand_pouring_fills_available_space_and_keeps_the_remainder() {
        let mut app = test_app();
        let (client, _, source, destination) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Beaker, &[("water", 20)]),
            (ContainerKind::Beaker, &[]),
        );
        let capacity = app
            .world()
            .get::<Container>(destination)
            .unwrap()
            .solution
            .available_volume();
        let water = app.world().resource::<ChemDb>().reagent("water");
        let _ = app
            .world_mut()
            .get_mut::<Container>(destination)
            .unwrap()
            .solution
            .add(water, capacity - Units::whole(5));
        combine(&mut app, client);
        assert_eq!(volume_of(&app, source, "water"), Units::whole(15));
        assert_eq!(volume_of(&app, destination, "water"), capacity);
        combine(&mut app, client);
        assert_eq!(volume_of(&app, source, "water"), Units::whole(15));
    }

    #[test]
    fn combining_needs_both_hands_full() {
        let mut app = test_app();
        let (client, player) = chemist(&mut app);
        app.world_mut().entity_mut(player).insert((
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand::default(),
        ));
        let mut container = Container::new(ContainerKind::Syringe);
        let water = app.world().resource::<ChemDb>().reagent("water");
        let _ = container.solution.add(water, Units::whole(5));
        let lonely = app
            .world_mut()
            .spawn((
                container,
                HeldBy(player),
                InventorySlot {
                    owner: player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        combine(&mut app, client);

        assert_eq!(
            volume_of(&app, lonely, "water"),
            Units::whole(5),
            "one full hand and one empty is not a combination"
        );
    }

    #[test]
    fn a_held_run_cannot_be_restarted_while_it_is_going() {
        // Both hands are committed for the length of the run. Without this a
        // held button would stack runs on one chemist and the last insert
        // would win, silently discarding the earlier batch's provenance.
        let mut app = test_app();
        let (client, player, _, _) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Beaker, &[("inaprovaline", 5)]),
            (ContainerKind::Beaker, &[("carbon", 5)]),
        );

        combine(&mut app, client);
        let started = app.world().get::<AgitationRun>(player).unwrap().clone();
        run_for(&mut app, 0.5);
        combine(&mut app, client);

        let now = app.world().get::<AgitationRun>(player).unwrap();
        assert!(
            now.elapsed_secs > started.elapsed_secs,
            "the second click must not reset the run in progress"
        );
    }

    #[test]
    fn a_batch_whose_beaker_is_gone_releases_the_hands() {
        // Setting the beaker down mid-run is allowed — the chemistry carries
        // on in whatever is holding it, which is what `tick_reactions` already
        // does for every beaker in the lab. But if the beaker is *destroyed*,
        // the run has nothing left to step, and the chemist must not be left
        // holding a component that refuses every future combination.
        let mut app = test_app();
        let (client, player, _, destination) = both_hands(
            &mut app,
            Hand::Right,
            (ContainerKind::Beaker, &[("inaprovaline", 5)]),
            (ContainerKind::Beaker, &[("carbon", 5)]),
        );

        combine(&mut app, client);
        assert!(app.world().get::<AgitationRun>(player).is_some());
        app.world_mut().entity_mut(destination).despawn();
        run_for(&mut app, 0.2);

        assert!(
            app.world().get::<AgitationRun>(player).is_none(),
            "a run with no destination left must clear itself"
        );
    }
}
