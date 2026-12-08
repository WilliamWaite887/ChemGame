//! Beakers, bottles, pills, two hands and a four-slot backpack.
//!
//! A container is an entity. [`InventorySlot`] records which actor owns it and
//! *where* they are carrying it — a [`Hand`], which everyone can see, or a
//! backpack cell, which nobody can until they search you. [`HeldBy`] marks the
//! items in hands specifically, so "what is this actor holding" stays a cheap
//! query. Keeping both relations on the item is what lets it move between a
//! bench, either chemist, an NPC, a locker and a machine without maintaining
//! parallel entity lists.

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{resolve_step, ResolveReport, Solution, Units};
use serde::{Deserialize, Serialize};

use crate::audio::{emit_world_sfx, EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{self, Solid};
use crate::machines::{chemist_entity, ReactionsFired};
use crate::net::is_authority;
use crate::player::{Chemist, LocalPlayer, PlayerCamera};
use crate::produce::Produce;
use crate::AppState;

/// Where a carried container sits in view: low and to the right, clear of the
/// crosshair so it never blocks what you are aiming at.
const HOLD_OFFSET: Vec3 = Vec3::new(0.26, -0.20, -0.5);

fn hand_sound(container: Option<&Container>) -> Sfx {
    if container
        .is_some_and(|container| is_glassware(container.kind) && !container.solution.is_empty())
    {
        Sfx::LiquidSlosh
    } else {
        Sfx::BackpackTake
    }
}

pub struct ContainerPlugin;

impl Plugin for ContainerPlugin {
    fn build(&self, app: &mut App) {
        app.add_client_message::<DropRequested>(Channel::Ordered)
            .add_client_message::<MoveItemRequested>(Channel::Ordered)
            .add_client_message::<SwitchHandRequested>(Channel::Ordered)
            .add_message::<EmitWorldSfx>()
            .add_systems(
                OnEnter(AppState::Playing),
                (
                    // Both ends need the glass material to draw with; only the
                    // authority decides what glassware exists.
                    load_container_assets,
                    spawn_starting_glassware
                        .in_set(crate::world_state::WorldLoadSet::SpawnDefaults)
                        .run_if(is_authority),
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    (
                        ensure_active_hand,
                        handle_switch_hand,
                        handle_move_item,
                        handle_pickup.after(crate::machines::handle_machine_interact),
                        handle_drop,
                        tick_armed_charges,
                        forget_emptied_loaders,
                    )
                        .chain()
                        .run_if(is_authority),
                    (
                        request_switch_hand.run_if(crate::settings::not_paused),
                        request_move_item.run_if(crate::settings::not_paused),
                        request_drop.run_if(crate::settings::not_paused),
                        // Runs everywhere: a replicated beaker arrives as
                        // contents and a position, and each end builds the
                        // glass for it.
                        dress_containers,
                        carry_held_containers,
                        sync_inventory_visibility,
                        hide_stored_items,
                        update_liquid_visuals,
                    )
                        .chain(),
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum ContainerKind {
    Beaker,
    LargeBeaker,
    Bottle,
    Pill,
    /// Draws from a container and injects. The only route that delivers a whole
    /// dose at once, which is what makes it worth the trip to the packager.
    Syringe,
    /// Sealed energetic payloads. Separate appended variants keep the fuse
    /// choice serializable without adding mutable configuration to every
    /// ordinary bottle and beaker.
    ChemicalCharge5,
    ChemicalCharge10,
    ChemicalCharge20,
    SprayBottle,
    Patch,
    /// A fresh single-use strip. Used colors are separate appended variants
    /// so the approximate reading replicates without another component.
    PhPaper,
    PhPaperStrongAcid,
    PhPaperAcid,
    PhPaperNeutral,
    PhPaperBase,
    PhPaperStrongBase,
    /// A refillable portable smoke projector. Appended so existing serialized
    /// container discriminants retain their meaning.
    SmokeProjector,
    /// A longer-range syringe. Draws and injects exactly like [`Self::Syringe`]
    /// — only its [`Self::reach`] differs — appended so it never renumbers the
    /// existing kinds.
    SyringeGun,
    /// A pressurized sprayer: same aimed-mist route as [`Self::SprayBottle`],
    /// but reaches further and — unlike a hand sprayer — hits every body
    /// caught in its cone, not just the one under the crosshair. See
    /// [`Self::is_cone_spray`].
    PressureSprayer,
    /// The cheap sibling of [`Self::PressureSprayer`]: same cone, weaker
    /// per-target dose (see [`Self::application_dose`]).
    WaterGun,
    /// Clears floor spills a swipe at a time. Holds nothing and never fills.
    Mop,
    /// A precise chemical jet: surface delivery beyond cone-sprayer range.
    ChemicalJet,
    /// A sealed 50u bulk supply container from the packager: measured out by
    /// whoever receives it, so never graded as a single dose.
    BulkContainer,
    /// A 200u stock tank on the wall manifold above the glassware rack
    /// (`machines::tanks`). Fixed in place: never picked up or packaged.
    StockTank,
}

impl ContainerKind {
    /// Ordered wire schema. Container variants are append-only because serde's
    /// binary representation uses their discriminants in multiplayer.
    pub const NETWORK_SCHEMA: &'static str = "Beaker|LargeBeaker|Bottle|Pill|Syringe|ChemicalCharge5|ChemicalCharge10|ChemicalCharge20|SprayBottle|Patch|PhPaper|PhPaperStrongAcid|PhPaperAcid|PhPaperNeutral|PhPaperBase|PhPaperStrongBase|SmokeProjector|SyringeGun|PressureSprayer|WaterGun|Mop|ChemicalJet|BulkContainer|StockTank";

    /// Every variant, in no particular order. Unlike [`Self::NETWORK_SCHEMA`]
    /// this is not wire-sensitive — it only drives which label textures
    /// `load_container_assets` loads up front — so nothing stops it being
    /// reordered or extended freely.
    pub const ALL: [ContainerKind; 24] = [
        ContainerKind::Beaker,
        ContainerKind::LargeBeaker,
        ContainerKind::Bottle,
        ContainerKind::Pill,
        ContainerKind::Syringe,
        ContainerKind::ChemicalCharge5,
        ContainerKind::ChemicalCharge10,
        ContainerKind::ChemicalCharge20,
        ContainerKind::SprayBottle,
        ContainerKind::Patch,
        ContainerKind::PhPaper,
        ContainerKind::PhPaperStrongAcid,
        ContainerKind::PhPaperAcid,
        ContainerKind::PhPaperNeutral,
        ContainerKind::PhPaperBase,
        ContainerKind::PhPaperStrongBase,
        ContainerKind::SmokeProjector,
        ContainerKind::SyringeGun,
        ContainerKind::PressureSprayer,
        ContainerKind::WaterGun,
        ContainerKind::Mop,
        ContainerKind::ChemicalJet,
        ContainerKind::BulkContainer,
        ContainerKind::StockTank,
    ];

    pub fn capacity(self) -> Units {
        match self {
            ContainerKind::Beaker => Units::whole(50),
            ContainerKind::LargeBeaker => Units::whole(100),
            ContainerKind::Bottle => Units::whole(30),
            ContainerKind::BulkContainer => Units::whole(50),
            ContainerKind::StockTank => Units::whole(200),
            ContainerKind::Pill => Units::whole(20),
            // Isolates the balance question to reach alone — a Syringe Gun
            // draws and injects exactly like a Syringe otherwise.
            ContainerKind::Syringe | ContainerKind::SyringeGun => Units::whole(15),
            ContainerKind::ChemicalCharge5
            | ContainerKind::ChemicalCharge10
            | ContainerKind::ChemicalCharge20 => Units::whole(50),
            ContainerKind::SprayBottle => Units::whole(30),
            // More capacity is the point of paying for the upgrade — more
            // shots before a trip back to refill.
            ContainerKind::PressureSprayer => Units::whole(45),
            ContainerKind::WaterGun => Units::whole(45),
            ContainerKind::ChemicalJet => Units::whole(30),
            // Never holds anything; see `body::handle_apply_held`.
            ContainerKind::Mop => Units::ZERO,
            ContainerKind::Patch => Units::whole(10),
            ContainerKind::PhPaper
            | ContainerKind::PhPaperStrongAcid
            | ContainerKind::PhPaperAcid
            | ContainerKind::PhPaperNeutral
            | ContainerKind::PhPaperBase
            | ContainerKind::PhPaperStrongBase => Units::ZERO,
            ContainerKind::SmokeProjector => Units::whole(30),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ContainerKind::Beaker => "Beaker",
            ContainerKind::LargeBeaker => "Large Beaker",
            ContainerKind::Bottle => "Bottle",
            ContainerKind::BulkContainer => "Bulk Container",
            ContainerKind::StockTank => "Stock Tank",
            ContainerKind::Pill => "Pill",
            ContainerKind::Syringe => "Syringe",
            ContainerKind::ChemicalCharge5 => "Chemical Charge (5s)",
            ContainerKind::ChemicalCharge10 => "Chemical Charge (10s)",
            ContainerKind::ChemicalCharge20 => "Chemical Charge (20s)",
            ContainerKind::SprayBottle => "Spray Bottle",
            ContainerKind::Patch => "Chemical Patch",
            ContainerKind::PhPaper => "Unused pH Paper",
            ContainerKind::PhPaperStrongAcid => "pH Paper — strong acid (0–2)",
            ContainerKind::PhPaperAcid => "pH Paper — acidic (3–5)",
            ContainerKind::PhPaperNeutral => "pH Paper — near neutral (6–8)",
            ContainerKind::PhPaperBase => "pH Paper — basic (9–11)",
            ContainerKind::PhPaperStrongBase => "pH Paper — strong base (12–14)",
            ContainerKind::SmokeProjector => "Smoke Projector",
            ContainerKind::SyringeGun => "Syringe Gun",
            ContainerKind::PressureSprayer => "Pressure Sprayer",
            ContainerKind::WaterGun => "Water Gun",
            ContainerKind::Mop => "Mop",
            ContainerKind::ChemicalJet => "Chemical Jet",
        }
    }

    /// Path under `assets/` to this kind's label texture, generated by
    /// `tools/gen_item_textures.py`. Every variant wraps a `Cylinder`, whose
    /// UV unwrap runs `u` once around the barrel and `v` from bottom cap to
    /// top cap (see that script's module doc), so each texture is one square
    /// image painted to read as glass, paper or metal at that layout.
    pub fn texture_path(self) -> &'static str {
        match self {
            ContainerKind::Beaker => "textures/items/beaker.png",
            ContainerKind::LargeBeaker => "textures/items/large_beaker.png",
            ContainerKind::Bottle => "textures/items/bottle.png",
            ContainerKind::Pill => "textures/items/pill.png",
            ContainerKind::Syringe => "textures/items/syringe.png",
            ContainerKind::ChemicalCharge5 => "textures/items/chemical_charge_5.png",
            ContainerKind::ChemicalCharge10 => "textures/items/chemical_charge_10.png",
            ContainerKind::ChemicalCharge20 => "textures/items/chemical_charge_20.png",
            ContainerKind::SprayBottle => "textures/items/spray_bottle.png",
            ContainerKind::Patch => "textures/items/patch.png",
            ContainerKind::PhPaper => "textures/items/ph_paper.png",
            ContainerKind::PhPaperStrongAcid => "textures/items/ph_paper_strong_acid.png",
            ContainerKind::PhPaperAcid => "textures/items/ph_paper_acid.png",
            ContainerKind::PhPaperNeutral => "textures/items/ph_paper_neutral.png",
            ContainerKind::PhPaperBase => "textures/items/ph_paper_base.png",
            ContainerKind::PhPaperStrongBase => "textures/items/ph_paper_strong_base.png",
            ContainerKind::SmokeProjector => "textures/items/smoke_projector.png",
            ContainerKind::SyringeGun => "textures/items/syringe_gun.png",
            ContainerKind::PressureSprayer => "textures/items/pressure_sprayer.png",
            ContainerKind::WaterGun => "textures/items/water_gun.png",
            // Drawn from plain shapes in `dress_containers`; this texture is
            // only loaded because every kind gets a material.
            ContainerKind::Mop => "textures/items/bottle.png",
            ContainerKind::ChemicalJet => "textures/items/pressure_sprayer.png",
            // ponytail: shares the bottle's label art until it gets its own.
            ContainerKind::BulkContainer => "textures/items/bottle.png",
            ContainerKind::StockTank => "textures/items/beaker.png",
        }
    }

    /// Radius and height of the glassware, in metres.
    pub fn dimensions(self) -> (f32, f32) {
        match self {
            ContainerKind::Beaker => (0.055, 0.13),
            ContainerKind::LargeBeaker => (0.07, 0.17),
            ContainerKind::Bottle => (0.035, 0.10),
            ContainerKind::BulkContainer => (0.06, 0.16),
            ContainerKind::StockTank => (0.15, 0.6),
            ContainerKind::Pill => (0.022, 0.012),
            ContainerKind::Syringe => (0.012, 0.09),
            ContainerKind::ChemicalCharge5
            | ContainerKind::ChemicalCharge10
            | ContainerKind::ChemicalCharge20 => (0.065, 0.10),
            ContainerKind::SprayBottle => (0.035, 0.12),
            ContainerKind::Patch => (0.025, 0.008),
            ContainerKind::PhPaper
            | ContainerKind::PhPaperStrongAcid
            | ContainerKind::PhPaperAcid
            | ContainerKind::PhPaperNeutral
            | ContainerKind::PhPaperBase
            | ContainerKind::PhPaperStrongBase => (0.018, 0.004),
            ContainerKind::SmokeProjector => (0.045, 0.15),
            ContainerKind::SyringeGun => (0.02, 0.16),
            ContainerKind::PressureSprayer => (0.05, 0.20),
            ContainerKind::WaterGun => (0.045, 0.14),
            ContainerKind::Mop => (0.06, 0.8),
            ContainerKind::ChemicalJet => (0.03, 0.14),
        }
    }

    /// Whether this is swallowed or injected in one go rather than measured out.
    ///
    /// What separates a dose from bulk supply. A beaker of something gets
    /// portioned later; a pill, a bottle or a syringe is taken as it comes,
    /// which is why only these can be graded as an overdose.
    pub fn is_single_dose(self) -> bool {
        matches!(
            self,
            ContainerKind::Pill
                | ContainerKind::Bottle
                | ContainerKind::Syringe
                | ContainerKind::SyringeGun
                | ContainerKind::Patch
        )
    }

    /// How far this item reaches, in metres. Every existing kind keeps the
    /// ordinary hand-reach distance; only the confrontation items extend it.
    /// First-pass constants, not tuned against real play.
    pub fn reach(self) -> f32 {
        match self {
            ContainerKind::SyringeGun => 6.0,
            ContainerKind::PressureSprayer => 4.5,
            ContainerKind::WaterGun => 5.0,
            ContainerKind::ChemicalJet => 7.0,
            _ => crate::interaction::REACH,
        }
    }

    /// Whether this item hits every body within an aimed cone rather than a
    /// single crosshair target. First-pass half-angle, not tuned.
    pub fn is_cone_spray(self) -> bool {
        matches!(
            self,
            ContainerKind::PressureSprayer | ContainerKind::WaterGun
        )
    }

    /// Half-angle of the cone, in degrees. Zero for anything that is not a
    /// cone spray — callers should gate on [`Self::is_cone_spray`] rather
    /// than trust this alone.
    pub fn cone_half_angle_deg(self) -> f32 {
        match self {
            ContainerKind::PressureSprayer | ContainerKind::WaterGun => 20.0,
            _ => 0.0,
        }
    }

    /// How much this item transfers per application — per hand-pour, per
    /// splash, or per airborne spray shot. Broad clouds share this fixed dose
    /// across bodies caught at their first contact plane. Reuses
    /// `body`'s own `SPRAY_DOSE`/`HAND_TRANSFER` constants rather than a
    /// second, driftable copy of the numbers.
    pub fn application_dose(self) -> Units {
        match self {
            ContainerKind::SprayBottle | ContainerKind::PressureSprayer => crate::body::SPRAY_DOSE,
            ContainerKind::WaterGun => crate::body::WATER_GUN_DOSE,
            ContainerKind::ChemicalJet => Units::whole(5),
            _ => crate::body::HAND_TRANSFER,
        }
    }

    /// Surface delivery tools share body, floor and antagonist chemical routes.
    pub fn is_spray(self) -> bool {
        matches!(
            self,
            Self::SprayBottle | Self::PressureSprayer | Self::WaterGun | Self::ChemicalJet
        )
    }

    pub(crate) fn nozzle(self) -> Vec3 {
        match self {
            Self::SprayBottle => Vec3::new(0.0, 0.055, -0.051),
            Self::PressureSprayer => Vec3::new(0.0, 0.054, -0.093),
            Self::WaterGun => Vec3::new(0.0, 0.027, -0.089),
            Self::ChemicalJet => Vec3::new(0.0, 0.050, -0.151),
            _ => Vec3::ZERO,
        }
    }

    pub fn charge_fuse(self) -> Option<f32> {
        match self {
            ContainerKind::ChemicalCharge5 => Some(5.0),
            ContainerKind::ChemicalCharge10 => Some(10.0),
            ContainerKind::ChemicalCharge20 => Some(20.0),
            _ => None,
        }
    }

    /// Retained enum values are readable in legacy saves, but no longer playable.
    pub fn is_ph_paper(self) -> bool {
        matches!(
            self,
            Self::PhPaper
                | Self::PhPaperStrongAcid
                | Self::PhPaperAcid
                | Self::PhPaperNeutral
                | Self::PhPaperBase
                | Self::PhPaperStrongBase
        )
    }
}

/// A container and what is in it.
#[derive(Component, Serialize, Deserialize)]
pub struct Container {
    pub kind: ContainerKind,
    pub solution: Solution,
}

/// Chemists who put something in this container, and so know what is in it
/// without a label. Session-local: cleared when the container empties.
#[derive(Component, Default, Serialize, Deserialize)]
pub struct LoadedBy(#[entities] pub Vec<Entity>);

/// Records `player` as having loaded `container`. Call wherever a player's
/// action adds liquid to a container.
pub fn note_loader(commands: &mut Commands, container: Entity, player: Entity) {
    commands
        .entity(container)
        .queue(move |mut entity: EntityWorldMut| {
            if let Some(mut loaded) = entity.get_mut::<LoadedBy>() {
                if !loaded.0.contains(&player) {
                    loaded.0.push(player);
                }
            } else {
                entity.insert(LoadedBy(vec![player]));
            }
        });
}

fn forget_emptied_loaders(
    mut commands: Commands,
    emptied: Query<(Entity, &Container), (With<LoadedBy>, Changed<Container>)>,
) {
    for (entity, container) in &emptied {
        if container.solution.is_empty() {
            commands.entity(entity).remove::<LoadedBy>();
        }
    }
}

/// A placed charge counting down on the authority. It remains pickable and
/// movable; only delivering, drinking and pouring are forbidden by its kind.
#[derive(Component, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub struct ArmedCharge {
    pub remaining_secs: f32,
    #[entities]
    pub owner: Entity,
}

fn tick_armed_charges(
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut charges: Query<(Entity, &mut ArmedCharge, &mut Container)>,
    mut fired: MessageWriter<ReactionsFired>,
) {
    let Some(db) = db else {
        return;
    };
    for (entity, mut armed, mut container) in &mut charges {
        armed.remaining_secs -= time.delta_secs();
        if armed.remaining_secs > 0.0 {
            continue;
        }
        let (_, report) = container.mutate(&db, |solution| {
            solution.temperature = chem_sim::Kelvin(600.0)
        });
        if let Some(message) = ReactionsFired::from_report(entity, &report) {
            fired.write(message);
        }
        // A valid charge always reports an explosion and is despawned by the
        // hazard consumer. Leaving attribution attached until then ensures
        // the blast is credited even across deferred command boundaries.
        armed.remaining_secs = f32::INFINITY;
    }
}

impl Container {
    pub fn new(kind: ContainerKind) -> Self {
        Container {
            kind,
            solution: Solution::new(kind.capacity()),
        }
    }

    /// Changes the contents and immediately reacts them.
    ///
    /// Every mutation goes through here so reactions can never be forgotten —
    /// a beaker that has had reagent added but not resolved would show the
    /// player ingredients that should already have become medicine.
    ///
    /// Steps by **zero seconds**, which is not the same as doing nothing:
    /// `resolve_step` runs every reaction with no `rate` to completion exactly
    /// as `resolve` always did, and leaves every *rated* one where it stands.
    /// That split is what keeps a slow batch honest. Pouring into a beaker
    /// must not advance the batch already in it by a frame's worth on the
    /// strength of having been touched — and, more importantly, an instant
    /// reaction has to stay instant *here*, because delivery grading and the
    /// panel both read the beaker in the same frame it was poured into.
    /// `machines::tick_reactions` is what advances the rated ones.
    pub fn mutate<R>(
        &mut self,
        db: &ChemDb,
        change: impl FnOnce(&mut Solution) -> R,
    ) -> (R, ResolveReport) {
        let result = change(&mut self.solution);
        let report = resolve_step(&mut self.solution, &db.reactions, 0.0);
        (result, report)
    }
}

/// Carried by this player. Source of truth for who holds what.
///
/// `#[entities]` is what lets this survive replication: the entity id means
/// nothing on the other end without being mapped to the client's own id for
/// the same player.
#[derive(Component, Serialize, Deserialize)]
pub struct HeldBy(#[entities] pub Entity);

/// Which hand an item is in. Both hands carry; the active one acts — see
/// [`ActiveHand`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Hand {
    Left,
    /// The hand a chemist starts with active, for no better reason than that
    /// most people are right-handed.
    #[default]
    Right,
}

impl Hand {
    pub const ALL: [Hand; 2] = [Hand::Left, Hand::Right];

    pub fn label(self) -> &'static str {
        match self {
            Hand::Left => "Left hand",
            Hand::Right => "Right hand",
        }
    }

    /// The other one. With exactly two hands this is what "switch" means.
    pub fn other(self) -> Hand {
        match self {
            Hand::Left => Hand::Right,
            Hand::Right => Hand::Left,
        }
    }
}

/// Where a carried item sits: in a hand, where everyone can see it, or in the
/// backpack, where nobody can until they search you.
///
/// The relation lives on the item so despawning an item automatically frees
/// its place without maintaining a second entity list.
///
/// The backpack is deliberately *passive storage*: an item in a pack slot is
/// hidden from the world, the interaction raycast and NPC perception, and no
/// verb can act on it. Everything a chemist actually does happens in a hand.
/// That is what keeps every `HeldBy` call site dealing in hands alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CarrySlot {
    Hand(Hand),
    Pack(u8),
}

impl CarrySlot {
    /// The hand this slot is, if it is one. The single place code asks
    /// "is this thing actually in a hand?".
    pub fn hand(self) -> Option<Hand> {
        match self {
            CarrySlot::Hand(hand) => Some(hand),
            CarrySlot::Pack(_) => None,
        }
    }

    pub fn is_hand(self) -> bool {
        self.hand().is_some()
    }

    /// Whether this is a slot an actor can actually own — a guard for values
    /// arriving from a save file or off the wire.
    pub fn is_valid(self) -> bool {
        match self {
            CarrySlot::Hand(_) => true,
            CarrySlot::Pack(slot) => slot < BACKPACK_SLOTS,
        }
    }
}

/// Backpack cells, numbered left to right. Four, plus the two hands, is six
/// places to put something — two more than the flat hotbar that preceded them.
pub const BACKPACK_SLOTS: u8 = 4;

/// Every place one actor can carry something, hands first.
pub fn all_carry_slots() -> impl Iterator<Item = CarrySlot> {
    Hand::ALL
        .into_iter()
        .map(CarrySlot::Hand)
        .chain((0..BACKPACK_SLOTS).map(CarrySlot::Pack))
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, MapEntities)]
pub struct InventorySlot {
    #[entities]
    pub owner: Entity,
    pub slot: CarrySlot,
}

/// Which hand acts.
///
/// Both hands carry, and both are visible to everyone; only one of them is
/// *doing* things. Left click uses it, `Q` drops what is in it, `E` hands it
/// over. Routing every verb through one active hand is what keeps "which hand
/// did you mean" a single question answered by the scroll wheel, rather than a
/// question every verb has to ask separately.
///
/// Replicated because the other chemist sees which hand you are working with,
/// and because Phase 3's NPCs answer the same question about themselves.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveHand(pub Hand);

/// Requests the other hand become the active one. No field: there are two
/// hands, so "switch" is unambiguous, and a message that named a hand could
/// be replayed to force a particular one.
#[derive(Message, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SwitchHandRequested;

/// Requests moving a carried item from one place to another. One message
/// covers hand↔hand, hand↔pack and pack↔pack, because all three are the same
/// operation: swap whatever is in `from` with whatever is in `to`.
#[derive(Message, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MoveItemRequested {
    pub from: CarrySlot,
    pub to: CarrySlot,
}

/// Finds a free place, preferring `preferred` so picking something up with an
/// empty hand immediately puts it in view. Hands are searched before the pack:
/// what you just picked up should be in your hand, ready to use.
///
/// `reserved` is used by handlers that may accept several requests in one
/// frame. Deferred commands do not appear in a query until the handler
/// returns, so reservations prevent two valid requests claiming one cell.
pub fn free_carry_slot(
    owner: Entity,
    preferred: Option<CarrySlot>,
    inventory: &Query<&InventorySlot>,
    reserved: &[(Entity, CarrySlot)],
) -> Option<CarrySlot> {
    let taken = |slot: CarrySlot| {
        inventory
            .iter()
            .any(|entry| entry.owner == owner && entry.slot == slot)
            || reserved
                .iter()
                .any(|(holder, held)| *holder == owner && *held == slot)
    };
    if let Some(preferred) = preferred {
        if preferred.is_valid() && !taken(preferred) {
            return Some(preferred);
        }
    }
    all_carry_slots().find(|slot| !taken(*slot))
}

/// The item in one specific hand, if any.
///
/// Every verb the player aimed with a mouse button resolves through this, so
/// "which hand did they mean" is answered by the request rather than by
/// whichever item the ECS happened to iterate first.
pub fn item_in_hand(
    owner: Entity,
    hand: Hand,
    inventory: &Query<(Entity, &InventorySlot)>,
) -> Option<Entity> {
    inventory.iter().find_map(|(item, entry)| {
        (entry.owner == owner && entry.slot == CarrySlot::Hand(hand)).then_some(item)
    })
}

/// What is in the actor's *active* hand — the one that clicks, drops and hands
/// over.
///
/// This is the answer for every verb the player did not aim with a hand
/// explicitly: labelling, inspecting, handing an item to a crew member. There
/// is no tie-break to get wrong, because the scroll wheel already decided.
pub fn active_hand_item(
    owner: Entity,
    active: &Query<&ActiveHand>,
    inventory: &Query<(Entity, &InventorySlot)>,
) -> Option<Entity> {
    let hand = active.get(owner).ok()?.0;
    item_in_hand(owner, hand, inventory)
}

/// Sitting in this machine's container slot.
#[derive(Component, Serialize, Deserialize)]
pub struct InSlot(#[entities] pub Entity);

/// Sitting in this machine's *second* container slot.
///
/// Only delivery windows have one — a
/// second, distinct component rather than an index on [`InSlot`], so every
/// other machine and every existing single-slot call site stays exactly as
/// it was: nothing about them changes shape to make room for a slot they
/// will never have.
#[derive(Component, Serialize, Deserialize)]
pub struct InSlotB(#[entities] pub Entity);

/// Sitting in this machine's third container slot.
///
/// Delivery windows use all three slots; other equipment never receives this
/// relation. Keeping the relation on the item preserves the same replication
/// and despawn behavior as [`InSlot`] and [`InSlotB`].
#[derive(Component, Serialize, Deserialize)]
pub struct InSlotC(#[entities] pub Entity);

/// Shut away in this locker.
///
/// The same shape as [`InSlot`], and for the same reason: storage is a
/// relation, not a list. A locker holding a `Vec<Entity>` would have to be kept
/// in step with every other way an item can leave the world, and would have to
/// put a list of entity ids on the wire to do it. This way the item carries the
/// fact, replication maps the single id it holds, and an item that is destroyed
/// takes its own membership with it.
///
/// Says nothing about *what* is stored — that is the whole point of a locker,
/// and why anything added to the game later needs no work here to be storable.
#[derive(Component, Serialize, Deserialize)]
pub struct Stored(#[entities] pub Entity);

/// How many matching items share one space in a locker or the mailbox.
pub const STACK_LIMIT: usize = 10;

/// What makes two stored items interchangeable, so they can share a space.
///
/// A stack is still that many real items: each keeps its own entity, and
/// taking one out hands back one. Only storage capacity and its panels know
/// stacks exist, so nothing that fills, pours, loads or counts an item has to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum StackKey {
    /// A plant of this kind and quality. Soil residue is server-only and
    /// invisible, so it does not split a stack.
    Produce(Produce),
    /// An empty, unlabelled container of this kind.
    Empty(ContainerKind),
}

/// The stack an item joins, or `None` for one that always takes its own space.
pub fn stack_key(
    produce: Option<&Produce>,
    container: Option<&Container>,
    label: Option<&crate::labels::Label>,
    armed: bool,
) -> Option<StackKey> {
    if armed {
        return None;
    }
    if let Some(produce) = produce {
        return Some(StackKey::Produce(*produce));
    }
    let container = container?;
    let labelled = label.is_some_and(|label| !label.0.trim().is_empty());
    (container.solution.is_empty() && !labelled).then_some(StackKey::Empty(container.kind))
}

/// Every part [`stack_key`] reads, for any entity.
pub type StackParts<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static Produce>,
        Option<&'static Container>,
        Option<&'static crate::labels::Label>,
        Has<ArmedCharge>,
    ),
>;

/// The stack `item` would join, read from [`StackParts`].
pub fn stack_key_of(parts: &StackParts, item: Entity) -> Option<StackKey> {
    parts
        .get(item)
        .ok()
        .and_then(|(produce, container, label, armed)| stack_key(produce, container, label, armed))
}

/// Spaces `items` take once matching ones are stacked [`STACK_LIMIT`] deep.
pub fn spaces(items: impl IntoIterator<Item = Option<StackKey>>) -> usize {
    let mut stacks = std::collections::HashMap::<StackKey, usize>::new();
    let mut loose = 0;
    for key in items {
        match key {
            Some(key) => *stacks.entry(key).or_default() += 1,
            None => loose += 1,
        }
    }
    loose
        + stacks
            .values()
            .map(|count| count.div_ceil(STACK_LIMIT))
            .sum::<usize>()
}

/// How far above a surface an item's origin sits when it is set down.
///
/// Glassware is a cylinder centred on its origin, so half its height. Anything
/// else is a small prop, and a couple of centimetres keeps it clear of the floor
/// without every future item having to declare a size.
pub fn set_down_lift(container: Option<&Container>) -> f32 {
    container.map_or(0.06, |container| container.kind.dimensions().1 * 0.5)
}

/// The liquid mesh inside a container, kept in sync with its contents.
#[derive(Component)]
pub struct LiquidVisual {
    pub container: Entity,
}

/// Animated locally; the replicated interaction root never moves for a gesture.
///
/// Not only a container's: every pickable item draws through one (see
/// [`dress_item_visual`]), because it is what `stagecraft::animate_items`
/// moves into the holder's hand.
#[derive(Component)]
pub(crate) struct ContainerVisual(pub Entity);

/// Dresses a non-container pickable the way `dress_containers` dresses a
/// beaker: the name on the replicated root, the mesh on a [`ContainerVisual`]
/// child. A mesh on the root itself could never be put in a hand without
/// moving — and re-replicating — the root every frame.
pub(crate) fn dress_item_visual(
    commands: &mut Commands,
    item: Entity,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    label: impl Into<String>,
) {
    commands
        .entity(item)
        .insert((Interactable::new(label), Visibility::Inherited));
    commands.spawn((
        ContainerVisual(item),
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::default(),
        Visibility::Inherited,
        ChildOf(item),
    ));
}

pub(crate) fn model_path(kind: ContainerKind) -> Option<&'static str> {
    Some(match kind {
        ContainerKind::Beaker => "3dassets/glb/chem_beaker.glb",
        ContainerKind::LargeBeaker => "3dassets/glb/chem_large_beaker.glb",
        ContainerKind::Bottle => "3dassets/glb/chem_bottle.glb",
        ContainerKind::BulkContainer => "3dassets/glb/chem_bulk_container.glb",
        ContainerKind::Syringe => "3dassets/glb/chem_syringe.glb",
        ContainerKind::ChemicalCharge5
        | ContainerKind::ChemicalCharge10
        | ContainerKind::ChemicalCharge20 => "3dassets/glb/chem_charge.glb",
        ContainerKind::SprayBottle => "3dassets/glb/chem_spray_bottle.glb",
        ContainerKind::PressureSprayer => "3dassets/glb/chem_pressure_sprayer.glb",
        ContainerKind::WaterGun => "3dassets/glb/chem_water_gun.glb",
        ContainerKind::SyringeGun => "3dassets/glb/chem_syringe_gun.glb",
        ContainerKind::ChemicalJet => "3dassets/glb/chem_chemical_jet.glb",
        _ => return None,
    })
}

/// A container's liquid column: `(radius, full height, centre y)` in the
/// visual's space.
pub(crate) fn liquid_geometry(kind: ContainerKind) -> (f32, f32, f32) {
    let (radius, height) = kind.dimensions();
    match kind {
        ContainerKind::Bottle => (0.030, 0.064, -0.015),
        ContainerKind::Syringe => (0.009, 0.051, -0.003),
        ContainerKind::SprayBottle => (0.029, 0.070, -0.009),
        ContainerKind::PressureSprayer => (0.043, 0.134, -0.020),
        ContainerKind::WaterGun => (0.029, 0.053, 0.053),
        ContainerKind::SyringeGun => (0.009, 0.081, 0.051),
        ContainerKind::ChemicalJet => (0.024, 0.065, 0.064),
        _ => (radius * 0.86, height * 0.92, 0.0),
    }
}

/// Materials shared by all glassware of a given kind.
///
/// One material per [`ContainerKind`] rather than one shared glass material:
/// each kind has its own label texture from `tools/gen_item_textures.py`, so
/// a beaker and a chemical charge no longer look alike except for size.
#[derive(Resource)]
pub struct ContainerAssets {
    materials: std::collections::HashMap<ContainerKind, Handle<StandardMaterial>>,
    scenes: std::collections::HashMap<ContainerKind, Handle<WorldAsset>>,
}

impl ContainerAssets {
    fn material(&self, kind: ContainerKind) -> Handle<StandardMaterial> {
        self.materials.get(&kind).cloned().unwrap_or_else(|| {
            panic!("no material loaded for {kind:?} — is it missing from ContainerKind::ALL?")
        })
    }
}

/// Whether this kind's label texture is meant to be seen through — real
/// glassware — or an opaque tool/paper/casing. Only glassware keeps the
/// alpha-blended look; everything else was rendering as translucent blue
/// glass regardless of what it actually was, which read as a rendering bug
/// on a sealed chemical charge or a paper pH strip.
pub(crate) fn is_glassware(kind: ContainerKind) -> bool {
    matches!(
        kind,
        ContainerKind::Beaker
            | ContainerKind::LargeBeaker
            | ContainerKind::Bottle
            | ContainerKind::Syringe
            | ContainerKind::SyringeGun
            | ContainerKind::SprayBottle
            | ContainerKind::PressureSprayer
            | ContainerKind::WaterGun
            | ContainerKind::ChemicalJet
            | ContainerKind::StockTank
    )
}

/// The distance from an authored model's origin to its lowest point. Display
/// shelves and the filling tray need this contact point rather than the
/// nominal gameplay envelope (the syringe and spray bottle are asymmetric).
pub(crate) fn display_lift(kind: ContainerKind) -> f32 {
    match kind {
        ContainerKind::Syringe | ContainerKind::SprayBottle => 0.05,
        ContainerKind::ChemicalCharge5
        | ContainerKind::ChemicalCharge10
        | ContainerKind::ChemicalCharge20 => 0.048,
        _ => kind.dimensions().1 * 0.5,
    }
}

/// A still, empty container drawn the way [`dress_containers`] draws one,
/// centred at `transform`: no container, nothing to pick up.
pub(crate) fn spawn_display_model(
    commands: &mut Commands,
    assets: &ContainerAssets,
    meshes: &mut Assets<Mesh>,
    kind: ContainerKind,
    parent: Entity,
    transform: Transform,
) {
    let mut model = commands.spawn((transform, Visibility::Inherited, ChildOf(parent)));
    if let Some(scene) = assets.scenes.get(&kind) {
        model.insert(WorldAssetRoot(scene.clone()));
    } else {
        let (radius, height) = kind.dimensions();
        model.insert((
            Mesh3d(meshes.add(Cylinder::new(radius, height))),
            MeshMaterial3d(assets.material(kind)),
        ));
    }
}

/// Puts a container in the world and returns its entity.
///
/// Deliberately spawns no mesh. What a beaker *is* — its kind and its
/// contents — is shared lab state and replicates; how it is drawn is each
/// end's own business, and [`dress_containers`] handles that on both.
pub fn spawn_container(commands: &mut Commands, kind: ContainerKind, position: Vec3) -> Entity {
    commands
        .spawn((
            Container::new(kind),
            Transform::from_translation(position),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

pub(crate) fn load_container_assets(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let by_kind = ContainerKind::ALL
        .into_iter()
        .map(|kind| {
            let texture: Handle<Image> = asset_server.load(kind.texture_path());
            let material = if is_glassware(kind) {
                materials.add(StandardMaterial {
                    base_color_texture: Some(texture),
                    base_color: Color::srgba(1.0, 1.0, 1.0, 0.55),
                    alpha_mode: AlphaMode::Blend,
                    perceptual_roughness: 0.05,
                    metallic: 0.0,
                    ..default()
                })
            } else {
                materials.add(StandardMaterial {
                    base_color_texture: Some(texture),
                    perceptual_roughness: 0.55,
                    ..default()
                })
            };
            (kind, material)
        })
        .collect();

    let scenes = ContainerKind::ALL
        .into_iter()
        .filter_map(|kind| {
            model_path(kind).map(|path| {
                (
                    kind,
                    asset_server.load(GltfAssetLabel::Scene(0).from_asset(path)),
                )
            })
        })
        .collect();
    commands.insert_resource(ContainerAssets {
        materials: by_kind,
        scenes,
    });
}

/// Builds the glass for every container that has appeared, however it got here.
///
/// Keyed on `Added<Container>`, so one code path covers a beaker spawned
/// locally by the authority and one that arrived over the wire. Dimensions
/// come from the kind, which is replicated, so the two ends always agree.
pub(crate) fn dress_containers(
    mut commands: Commands,
    assets: Option<Res<ContainerAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    containers: Query<(Entity, &Container, Option<&crate::bench::InBench>), Added<Container>>,
) {
    let Some(assets) = assets else {
        return;
    };

    for (entity, container, bench) in &containers {
        let kind = container.kind;
        let (radius, height) = kind.dimensions();

        commands.entity(entity).insert_if_new(Visibility::Inherited);
        let visual = commands
            .spawn((
                ContainerVisual(entity),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(entity),
            ))
            .id();
        if kind == ContainerKind::Mop {
            dress_mop(&mut commands, visual, &mut meshes, &mut materials, height);
        } else if let Some(scene) = assets.scenes.get(&kind) {
            commands
                .entity(visual)
                .insert(WorldAssetRoot(scene.clone()));
        } else {
            commands.entity(visual).insert((
                Mesh3d(meshes.add(Cylinder::new(radius, height))),
                MeshMaterial3d(assets.material(kind)),
            ));
        }
        if kind == ContainerKind::SprayBottle {
            crate::stagecraft::dress_spray_trigger(
                &mut commands,
                visual,
                &mut meshes,
                &mut materials,
            );
        }
        // Most glassware uses its kind as the prompt. Debug fixtures and
        // future authored samples may arrive with a more useful replicated
        // label already, and presentation must not erase gameplay data just
        // because the local mesh was built a frame later.
        if !crate::bench::fixed_vessel(bench) && kind != ContainerKind::StockTank {
            commands
                .entity(entity)
                .insert_if_new(Interactable::new(kind.label()));
        }

        // The liquid is a child cylinder, scaled down as the container empties.
        // It starts invisible because a fresh container is empty; the first
        // run of `update_liquid_visuals` corrects a full one.
        if !is_glassware(kind) {
            continue;
        }
        let (liquid_radius, liquid_height, _) = liquid_geometry(kind);
        let liquid_material = materials.add(StandardMaterial {
            base_color: Color::srgb(0.5, 0.5, 0.5),
            perceptual_roughness: 0.25,
            ..default()
        });
        commands.spawn((
            Mesh3d(meshes.add(Cylinder::new(liquid_radius, liquid_height))),
            MeshMaterial3d(liquid_material),
            Transform::default(),
            Visibility::Hidden,
            LiquidVisual { container: entity },
            ChildOf(visual),
        ));
    }
}

/// A mop: a steel pole and a ragged head at its foot, centred on the item so
/// it stands on a bench and hangs from a hand like any other container.
fn dress_mop(
    commands: &mut Commands,
    visual: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    height: f32,
) {
    let pole = materials.add(StandardMaterial {
        base_color: Color::srgb(0.55, 0.58, 0.62),
        metallic: 0.6,
        perceptual_roughness: 0.4,
        ..default()
    });
    let head = materials.add(StandardMaterial {
        base_color: Color::srgb(0.82, 0.80, 0.70),
        perceptual_roughness: 1.0,
        reflectance: 0.1,
        ..default()
    });
    commands.spawn((
        Mesh3d(meshes.add(Cylinder::new(0.012, height))),
        MeshMaterial3d(pole),
        Transform::default(),
        ChildOf(visual),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cylinder::new(0.06, 0.12))),
        MeshMaterial3d(head),
        Transform::from_xyz(0.0, -height * 0.5 + 0.06, 0.0),
        ChildOf(visual),
    ));
}

fn spawn_starting_glassware(
    mut commands: Commands,
    restored: Option<Res<crate::world_state::PendingWorldState>>,
) {
    // A world snapshot owns the complete item population. Spawning the starter
    // rack as well would duplicate every original beaker on every reload.
    if restored.is_some_and(|restored| restored.loaded_from_disk()) {
        return;
    }
    // Beakers start on the glassware rack's top spots for their size.
    if let Some(rack) = crate::lab::fallback_machine_root("rack.main") {
        let slots = crate::machines::packaging::rack_slots(&rack);
        for (kind, n) in [(ContainerKind::Beaker, 2), (ContainerKind::LargeBeaker, 3)] {
            for (_, at) in slots.iter().filter(|(k, _)| *k == kind).take(n) {
                spawn_container(&mut commands, kind, *at);
            }
        }
    }
    // The rest sit on the front edge of `bench.b` (TB 88, 140; world -3.5,
    // -2.2, facing -Z toward the ChemMasters), clear of its sockets.
    for (kind, x) in [(ContainerKind::Syringe, -4.18), (ContainerKind::Mop, -4.50)] {
        let height = kind.dimensions().1;
        spawn_container(
            &mut commands,
            kind,
            Vec3::new(x, 0.95 + height * 0.5, -2.52),
        );
    }
}

/// A chemist wants to put down whatever they are carrying.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct DropRequested;

/// Everything a chemist can pick up off a bench.
///
/// `rogue_security::Deterrent` joins this for the same reason `Produce`
/// already does: it is not a container either, but carrying is defined by
/// `HeldBy` alone, and `carry_held_containers` already attaches *any* newly
/// held entity to the camera generically, so nothing else here needs to
/// change for it to be pickable.
type Pickable<'w, 's> = Query<
    'w,
    's,
    Option<&'static crate::bench::InBench>,
    Or<(
        With<Container>,
        With<Produce>,
        With<crate::rogue_security::Deterrent>,
        With<crate::social::SocialParcel>,
        With<crate::analysis_reports::AnalysisReport>,
        With<crate::machines::Overclock>,
        With<crate::combat::MeleeWeapon>,
        With<crate::spy::AssayCartridge>,
        With<crate::changeling::ContainmentCase>,
    )>,
>;

/// Server-side pickup. Only `HeldBy` changes here; how a carried beaker looks
/// is the holder's own business, handled in [`carry_held_containers`].
///
/// Produce is pickable too. It is not a container — it holds no solution and
/// must never be gradeable at the delivery window — but carrying is defined by
/// `HeldBy` alone, so everything downstream of this treats the two alike.
fn handle_pickup(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    pickable: Pickable,
    held: Query<&HeldBy>,
    inventory: Query<&InventorySlot>,
    stored: Query<&Stored>,
    custody: Query<(), With<crate::security_case::CaseCustody>>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<(&Body, &Bloodstream)>,
    active: Query<&ActiveHand>,
    transforms: Query<&Transform>,
    contents: Query<&Container>,
    docked: crate::machines::DockedVesselAccess,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut reserved = Vec::new();
    let mut picked_up = std::collections::HashSet::new();
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        // Someone on the floor cannot reach the bench.
        if bodies
            .get(player)
            .is_ok_and(|(body, blood)| body.0.collapsed || blood.0.incapacitated())
        {
            continue;
        }
        if !pickable
            .get(request.target)
            .is_ok_and(|slot| !crate::bench::fixed_vessel(slot))
            || contents
                .get(request.target)
                .is_ok_and(|c| c.kind == ContainerKind::StockTank)
            || held.contains(request.target)
            || inventory.contains(request.target)
        {
            continue;
        }
        // Belt and braces. A stored item is hidden, so the crosshair cannot
        // land on one — but the target comes off the wire, and the server does
        // not take a client's word for what it can see.
        if stored.contains(request.target)
            || custody.contains(request.target)
            || !docked.allows(player, request.target)
            || picked_up.contains(&request.target)
        {
            continue;
        }
        // The active hand first, because it is the one every verb uses: a
        // beaker landing in the idle hand cannot be loaded or handed over
        // without a scroll the player has no reason to know about. Then the
        // other hand, then the backpack when both are full.
        let preferred = active.get(player).ok().map(|hand| CarrySlot::Hand(hand.0));
        let Some(slot) = free_carry_slot(player, preferred, &inventory, &reserved) else {
            continue;
        };
        reserved.push((player, slot));
        picked_up.insert(request.target);

        let mut item = commands.entity(request.target);
        item.remove::<InSlot>()
            .remove::<InSlotB>()
            .remove::<InSlotC>()
            .remove::<crate::bench::InBench>()
            .insert(InventorySlot {
                owner: player,
                slot,
            });
        if slot.is_hand() {
            item.insert(HeldBy(player));
        }
        if let (Some(station), Ok(vessel)) = (
            docked.station_of(request.target),
            contents.get(request.target),
        ) {
            crate::coop_signals::container_moved(
                &mut commands,
                station,
                player,
                vessel.kind,
                crate::coop_signals::ContainerMove::Took,
            );
        }
        if let Ok(at) = transforms
            .get(request.target)
            .or_else(|_| transforms.get(player))
        {
            let sound = if !slot.is_hand() {
                Sfx::BackpackStore
            } else {
                hand_sound(contents.get(request.target).ok())
            };
            emit_world_sfx(&mut sounds, sound, at.translation);
        }
    }
}

/// `PackSlotN` swaps the active hand with backpack cell N: whatever is in hand
/// goes in, whatever was in the cell comes out, ready to use. The number keys,
/// the D-pad and the backpack wheel on Tab all fire the same actions, so they
/// all do this. The other hand is never touched. Both empty sends nothing.
fn request_move_item(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    players: Query<
        (
            Entity,
            &crate::interaction::InteractionMode,
            Option<&ActiveHand>,
        ),
        With<LocalPlayer>,
    >,
    inventory: Query<&InventorySlot>,
    mut requests: MessageWriter<MoveItemRequested>,
) {
    let Ok((me, mode, active)) = players.single() else {
        return;
    };
    if !mode.is_roaming() {
        return;
    }
    let pressed = [
        (KeyCode::Digit1, crate::local_input::Action::PackSlot1, 0u8),
        (KeyCode::Digit2, crate::local_input::Action::PackSlot2, 1),
        (KeyCode::Digit3, crate::local_input::Action::PackSlot3, 2),
        (KeyCode::Digit4, crate::local_input::Action::PackSlot4, 3),
    ]
    .into_iter()
    .find_map(|(key, action, slot)| {
        crate::local_input::take_action(&mut input, action, keys.just_pressed(key))
            .then_some(CarrySlot::Pack(slot))
    });
    let Some(pack) = pressed else {
        return;
    };
    let occupied = |slot: CarrySlot| {
        inventory
            .iter()
            .any(|entry| entry.owner == me && entry.slot == slot)
    };
    let hand = CarrySlot::Hand(active.map_or_else(Hand::default, |hand| hand.0));
    // handle_move_item swaps two occupied slots, so one message covers stow,
    // draw and exchange alike.
    if occupied(hand) || occupied(pack) {
        requests.write(MoveItemRequested {
            from: hand,
            to: pack,
        });
    }
}

/// Scroll wheel switches hands. Either direction: with two hands there is no
/// "next", only "the other one", and making up-vs-down mean different hands
/// would be a distinction nobody could feel.
fn request_switch_hand(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    mut wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    players: Query<&crate::interaction::InteractionMode, With<LocalPlayer>>,
    mut requests: MessageWriter<SwitchHandRequested>,
) {
    // The wheel reaches `Action::SwitchHand` through `local_input::sample`,
    // like every other input. This reader is the headless-test fallback for
    // fixtures that omit the plugin — see `take_action`.
    let scrolled = wheel.read().any(|event| event.y != 0.0 || event.x != 0.0);
    if !players.iter().any(|mode| mode.is_roaming()) {
        return;
    }
    if crate::local_input::take_action(&mut input, crate::local_input::Action::SwitchHand, scrolled)
    {
        requests.write(SwitchHandRequested);
    }
}

/// Server-side hand switch. The actor comes from the connection, so one client
/// cannot switch the other chemist's hands.
fn handle_switch_hand(
    mut requests: MessageReader<FromClient<SwitchHandRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<(&Body, &Bloodstream)>,
    mut active: Query<&mut ActiveHand>,
    inventory: Query<&InventorySlot>,
    contents: Query<(&Container, &InventorySlot)>,
    transforms: Query<&Transform>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        if bodies
            .get(player)
            .is_ok_and(|(body, blood)| body.0.collapsed || blood.0.incapacitated())
        {
            continue;
        }
        if let Ok(mut active) = active.get_mut(player) {
            active.0 = active.0.other();
            if inventory
                .iter()
                .any(|entry| entry.owner == player && entry.slot == CarrySlot::Hand(active.0))
            {
                if let Ok(at) = transforms.get(player) {
                    let sound = hand_sound(contents.iter().find_map(|(container, entry)| {
                        (entry.owner == player && entry.slot == CarrySlot::Hand(active.0))
                            .then_some(container)
                    }));
                    emit_world_sfx(&mut sounds, sound, at.translation);
                }
            }
        }
    }
}

/// Every chemist has an active hand from the moment they exist, so no verb has
/// to cope with the component being absent.
fn ensure_active_hand(
    mut commands: Commands,
    chemists: Query<Entity, (Added<Chemist>, Without<ActiveHand>)>,
) {
    for chemist in &chemists {
        commands.entity(chemist).insert(ActiveHand::default());
    }
}

/// Server-side carry move. Swaps whatever sits in the two slots and keeps
/// [`HeldBy`] present on exactly the items that ended up in a hand.
///
/// The actor comes from the connection, never from the message, so one client
/// cannot rearrange the other chemist's backpack.
fn handle_move_item(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<MoveItemRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<(&Body, &Bloodstream)>,
    inventory: Query<(Entity, &InventorySlot)>,
    transforms: Query<&Transform>,
    contents: Query<&Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let MoveItemRequested { from, to } = request.message;
        if from == to || !from.is_valid() || !to.is_valid() {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        // Someone on the floor is not rummaging through their pack.
        if bodies
            .get(player)
            .is_ok_and(|(body, blood)| body.0.collapsed || blood.0.incapacitated())
        {
            continue;
        }
        let at = |slot: CarrySlot| {
            inventory.iter().find_map(|(item, entry)| {
                (entry.owner == player && entry.slot == slot).then_some(item)
            })
        };
        let (moving, displaced) = (at(from), at(to));
        if moving.is_none() && displaced.is_none() {
            continue;
        }
        for (item, slot) in [(moving, to), (displaced, from)] {
            let Some(item) = item else {
                continue;
            };
            if let Ok(at) = transforms.get(player) {
                let sound = if !slot.is_hand() {
                    Sfx::BackpackStore
                } else if from.is_hand() != to.is_hand() {
                    Sfx::BackpackTake
                } else {
                    hand_sound(contents.get(item).ok())
                };
                emit_world_sfx(&mut sounds, sound, at.translation);
            }
            let mut item = commands.entity(item);
            item.insert(InventorySlot {
                owner: player,
                slot,
            });
            if slot.is_hand() {
                item.insert(HeldBy(player));
            } else {
                item.remove::<HeldBy>();
            }
        }
    }
}

fn request_drop(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Res<crate::settings::Settings>,
    mut requests: MessageWriter<DropRequested>,
) {
    if crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::Drop,
        keys.just_pressed(settings.bindings.drop),
    ) {
        requests.write(DropRequested);
    }
}

/// Puts down whatever the chemist is carrying, on top of whatever is under it.
///
/// The height used to be a hardcoded `0.08` — floor level, whatever the chemist
/// was standing at. Setting a beaker down at a bench dropped it *through* the
/// bench and left it sitting inside the box, out of sight and out of reach of
/// the crosshair. [`lab::resting_place`] answers the question the constant was
/// standing in for: which surface is actually under the spot.
fn handle_drop(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<DropRequested>>,
    held: Query<(Entity, &InventorySlot, Option<&Container>)>,
    chemists: Query<(Entity, &Chemist)>,
    active: Query<&ActiveHand>,
    transforms: Query<&Transform>,
    solids: Query<(&Transform, &Solid)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut surfaces = None;

    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok(transform) = transforms.get(player) else {
            continue;
        };
        // Only the active hand lets go. Dropping both at once on one keypress
        // would make `Q` a far more destructive button than it looks.
        let Ok(active) = active.get(player) else {
            continue;
        };
        let wanted = CarrySlot::Hand(active.0);
        // Gathered once, and only if somebody actually dropped something: this
        // is every wall, bench and machine in the suite, and a drop is a
        // keypress rather than a per-frame event.
        let surfaces = surfaces.get_or_insert_with(|| {
            solids
                .iter()
                .map(|(transform, solid)| (transform.translation, solid.half_extents))
                .collect::<Vec<_>>()
        });

        for (container, entry, contents) in &held {
            if entry.owner != player || entry.slot != wanted {
                continue;
            }
            // Far enough forward to land on the bench you are facing rather
            // than between your feet, and near enough to still be inside the
            // reach the crosshair picks it back up at.
            let ahead = transform.translation + transform.forward() * 0.65;
            let resting = lab::resting_place(ahead, transform.translation, surfaces);
            let position = resting + Vec3::Y * set_down_lift(contents);
            commands
                .entity(container)
                .remove::<HeldBy>()
                .remove::<InventorySlot>()
                .insert(Transform::from_translation(position));
            if contents.is_some_and(|contents| {
                matches!(
                    contents.kind,
                    ContainerKind::Beaker | ContainerKind::LargeBeaker | ContainerKind::Bottle
                )
            }) {
                emit_world_sfx(&mut sounds, Sfx::GlassClunk, position);
            }
        }
    }
}

/// Client-side carry visual.
///
/// The beaker you are holding rides on your camera so it tracks your view with
/// no round trip. Someone else's beaker just sits at whatever position the
/// server replicated, which is all anyone needs to see.
fn carry_held_containers(
    mut commands: Commands,
    newly_held: Query<(
        Entity,
        &HeldBy,
        Option<&InventorySlot>,
        Option<&ChildOf>,
        &Transform,
    )>,
    mut dropped: RemovedComponents<HeldBy>,
    local: Query<Entity, With<LocalPlayer>>,
    cameras: Query<(Entity, &PlayerCamera)>,
    first_person_space: Query<(Entity, &ChildOf), With<crate::player::viewmodel::ViewmodelSpace>>,
    capture: Option<Res<crate::capture::CaptureState>>,
) {
    let Ok(me) = local.single() else {
        return;
    };
    let Some((camera, _)) = cameras.iter().find(|(_, camera)| camera.chemist == me) else {
        return;
    };
    // Your items share the arms' stretch with the FOV, so a beaker stays the
    // size of the hand holding it.
    let camera = first_person_space
        .iter()
        .find(|(_, parent)| parent.parent() == camera)
        .map_or(camera, |(space, _)| space);

    for (container, holder, slot, parent, transform) in &newly_held {
        let first_person = holder.0 == me && !capture.as_ref().is_some_and(|s| s.free_camera);
        let anchor = if first_person { camera } else { holder.0 };
        // Left-hand items sit on the other side of the view. Mirroring x
        // keeps both clear of the crosshair rather than stacking them.
        let hand = slot
            .and_then(|slot| slot.slot.hand())
            .unwrap_or(Hand::Right);
        let mirror = match hand {
            Hand::Right => 1.0,
            Hand::Left => -1.0,
        };
        let offset = if first_person {
            Vec3::new(HOLD_OFFSET.x * mirror, HOLD_OFFSET.y, HOLD_OFFSET.z)
        } else {
            Vec3::new(0.28 * mirror, -0.28, -0.26)
        };
        if parent.is_none_or(|p| p.parent() != anchor)
            || *transform != Transform::from_translation(offset)
        {
            commands
                .entity(container)
                .insert((ChildOf(anchor), Transform::from_translation(offset)));
        }
    }

    for container in dropped.read() {
        if let Ok(mut entity) = commands.get_entity(container) {
            entity.remove::<ChildOf>();
        }
    }
}

/// Backpack items exist and replicate, but stay invisible and out of the world
/// raycast until they are moved to a hand.
///
/// This is the visible half of the privacy rule: what is in your pack is not
/// drawn, so it cannot be seen by another player looking at you, and cannot be
/// hit by anyone's crosshair. `HeldBy` is present exactly on hand items — see
/// [`handle_move_item`] — so keying on it is the same question as "is this in
/// a hand".
///
/// Six places per actor is tiny, so this direct reconciliation is cheaper and
/// safer than coordinating several added/removed-component edge systems.
fn sync_inventory_visibility(
    mut commands: Commands,
    inventory: Query<(Entity, Has<HeldBy>, Option<&Visibility>), With<InventorySlot>>,
) {
    for (item, active, visibility) in &inventory {
        let wanted = if active {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if visibility.is_none_or(|current| *current != wanted) {
            commands.entity(item).insert(wanted);
        }
    }
}

/// Takes a stored item out of sight, and puts it back when it comes out.
///
/// Runs everywhere, keyed on the replicated [`Stored`] arriving or leaving, for
/// the reason every other presentation system here does: the authority decides
/// what is in the locker and both ends draw the consequence. Hiding is all the
/// hiding needed — the interaction raycast uses the default
/// `RayCastVisibility::VisibleInView`, so an invisible beaker is also one the
/// crosshair cannot reach through the locker door.
///
/// The liquid is a child of the glass, so it inherits this and no second pass
/// is needed for it.
fn hide_stored_items(
    mut commands: Commands,
    newly_stored: Query<Entity, Added<Stored>>,
    mut taken_out: RemovedComponents<Stored>,
) {
    for item in &newly_stored {
        commands.entity(item).insert(Visibility::Hidden);
    }

    // `commands.get_entity` rather than a plain `entity`: an item can leave the
    // locker by being despawned, and the removal fires either way.
    for item in taken_out.read() {
        if let Ok(mut entity) = commands.get_entity(item) {
            entity.insert(Visibility::Inherited);
        }
    }
}

/// Scales and tints the liquid mesh to match its container's contents.
pub(crate) fn update_liquid_visuals(
    db: Option<Res<ChemDb>>,
    containers: Query<&Container, Changed<Container>>,
    mut liquids: Query<(
        &LiquidVisual,
        &mut Transform,
        &mut Visibility,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Some(db) = db else {
        return;
    };

    for (liquid, mut transform, mut visibility, material) in &mut liquids {
        let Ok(container) = containers.get(liquid.container) else {
            continue;
        };

        let volume = container.solution.total_volume();
        if !volume.is_positive() {
            *visibility = Visibility::Hidden;
            continue;
        }

        let fill = (volume.as_f32() / container.kind.capacity().as_f32()).clamp(0.02, 1.0);
        *visibility = Visibility::Inherited;
        transform.scale.y = fill;
        // Cylinders are centred on their origin, so shrinking alone would
        // leave the liquid floating in the middle of the glass.
        let (_, height, center) = liquid_geometry(container.kind);
        transform.translation.y = center - (1.0 - fill) * height * 0.5;
        if let Some(z) = match container.kind {
            ContainerKind::WaterGun => Some(0.034),
            ContainerKind::SyringeGun => Some(-0.005),
            ContainerKind::ChemicalJet => Some(0.029),
            _ => None,
        } {
            transform.rotation = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
            transform.translation = Vec3::new(0.0, center, z + (1.0 - fill) * height * 0.5);
        }

        if let Some(material) = materials.get_mut(&material.0).as_mut() {
            let [r, g, b] = container.solution.color(&db.reagents);
            material.base_color = Color::srgb(r, g, b);
        }
    }
}

#[cfg(test)]
mod stack_tests {
    use super::*;
    use crate::produce::{CropQuality, ProduceId};

    #[test]
    fn plants_stack_by_kind_and_quality_and_glass_only_when_empty_and_unlabelled() {
        let poppy = Produce(ProduceId(0), CropQuality::Good);
        let aloe = Produce(ProduceId(1), CropQuality::Good);
        let prime_poppy = Produce(ProduceId(0), CropQuality::Prime);
        let empty = Container::new(ContainerKind::Beaker);
        let label = crate::labels::Label("mine".into());
        let blank = crate::labels::Label("  ".into());

        assert_eq!(
            stack_key(Some(&poppy), None, None, false),
            Some(StackKey::Produce(poppy))
        );
        assert_ne!(
            stack_key(Some(&poppy), None, None, false),
            stack_key(Some(&aloe), None, None, false)
        );
        assert_ne!(
            stack_key(Some(&poppy), None, None, false),
            stack_key(Some(&prime_poppy), None, None, false)
        );
        assert_eq!(
            stack_key(None, Some(&empty), None, false),
            Some(StackKey::Empty(ContainerKind::Beaker))
        );
        assert_eq!(stack_key(None, Some(&empty), Some(&label), false), None);
        assert_eq!(
            stack_key(None, Some(&empty), Some(&blank), false),
            Some(StackKey::Empty(ContainerKind::Beaker)),
            "a label with nothing written on it is no label"
        );
        assert_eq!(stack_key(None, Some(&empty), None, true), None, "armed");
        assert_eq!(stack_key(None, None, None, false), None);
    }

    #[test]
    fn spaces_stack_ten_deep_per_kind() {
        let beaker = Some(StackKey::Empty(ContainerKind::Beaker));
        let large = Some(StackKey::Empty(ContainerKind::LargeBeaker));
        assert_eq!(spaces([beaker; STACK_LIMIT]), 1);
        assert_eq!(spaces([beaker; STACK_LIMIT + 1]), 2);
        assert_eq!(spaces([beaker, large]), 2, "sizes stack separately");
        assert_eq!(spaces([None, None, beaker, beaker]), 3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::SystemState;

    #[test]
    fn direct_pickup_cannot_remove_a_fixed_bench_reaction_vessel() {
        let mut app = App::new();
        app.add_message::<FromClient<InteractRequested>>()
            .add_systems(Update, handle_pickup);
        app.world_mut().spawn((
            Chemist {
                client: ClientId::Server,
            },
            ActiveHand::default(),
        ));
        let bench = app.world_mut().spawn_empty().id();
        let fixed = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                crate::bench::InBench {
                    bench,
                    socket: crate::bench::BenchSocket::Reaction,
                },
            ))
            .id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: InteractRequested { target: fixed },
        });
        app.update();
        assert!(app.world().get::<InventorySlot>(fixed).is_none());
        assert!(app.world().get::<HeldBy>(fixed).is_none());
        assert!(app.world().get::<crate::bench::InBench>(fixed).is_some());
    }

    /// Picking something up should put it in a hand while one is free, and
    /// only then start filling the pack — a beaker you just picked up is no
    /// use to you buried in your backpack.
    #[test]
    fn pickup_fills_both_hands_before_the_backpack() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let mut state: SystemState<Query<&InventorySlot>> = SystemState::new(&mut world);
        let inventory = state.get(&world).unwrap();
        assert_eq!(
            free_carry_slot(owner, None, &inventory, &[]),
            Some(CarrySlot::Hand(Hand::Left)),
            "hands come first"
        );
        assert_eq!(
            free_carry_slot(
                owner,
                None,
                &inventory,
                &[(owner, CarrySlot::Hand(Hand::Left))]
            ),
            Some(CarrySlot::Hand(Hand::Right)),
            "two pickups in one frame must reserve different places"
        );
        state.apply(&mut world);

        for hand in Hand::ALL {
            world.spawn(InventorySlot {
                owner,
                slot: CarrySlot::Hand(hand),
            });
        }
        let mut state: SystemState<Query<&InventorySlot>> = SystemState::new(&mut world);
        let inventory = state.get(&world).unwrap();
        assert_eq!(
            free_carry_slot(owner, None, &inventory, &[]),
            Some(CarrySlot::Pack(0)),
            "with both hands full the pack takes the overflow"
        );
        state.apply(&mut world);

        for slot in 0..BACKPACK_SLOTS {
            world.spawn(InventorySlot {
                owner,
                slot: CarrySlot::Pack(slot),
            });
        }
        let mut state: SystemState<Query<&InventorySlot>> = SystemState::new(&mut world);
        let inventory = state.get(&world).unwrap();
        assert_eq!(
            free_carry_slot(owner, None, &inventory, &[]),
            None,
            "six places and no more"
        );
    }

    /// Another actor's full inventory must not make yours look full.
    #[test]
    fn carry_slots_are_counted_per_owner() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let stranger = world.spawn_empty().id();
        for slot in all_carry_slots() {
            world.spawn(InventorySlot {
                owner: stranger,
                slot,
            });
        }
        let mut state: SystemState<Query<&InventorySlot>> = SystemState::new(&mut world);
        let inventory = state.get(&world).unwrap();
        assert_eq!(
            free_carry_slot(owner, None, &inventory, &[]),
            Some(CarrySlot::Hand(Hand::Left))
        );
    }

    fn move_app() -> App {
        let mut app = App::new();
        app.add_message::<FromClient<MoveItemRequested>>()
            .add_message::<EmitWorldSfx>()
            .add_systems(Update, handle_move_item);
        app
    }

    /// Stowing drops `HeldBy`; drawing restores it. That component is what
    /// every other system reads to answer "is this in a hand", and what an
    /// NPC's perception will key on, so it has to track the slot exactly.
    #[test]
    fn moving_between_hand_and_pack_tracks_held_by() {
        let mut app = move_app();
        let owner = app
            .world_mut()
            .spawn(Chemist {
                client: ClientId::Server,
            })
            .id();
        app.world_mut()
            .entity_mut(owner)
            .insert(Transform::from_xyz(1.0, 1.7, 2.0));
        let item = app
            .world_mut()
            .spawn((
                InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(Hand::Right),
                },
                HeldBy(owner),
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: MoveItemRequested {
                from: CarrySlot::Hand(Hand::Right),
                to: CarrySlot::Pack(2),
            },
        });
        app.update();
        assert!(
            app.world().get::<HeldBy>(item).is_none(),
            "an item in the pack is not in a hand"
        );
        assert_eq!(
            app.world().get::<InventorySlot>(item).unwrap().slot,
            CarrySlot::Pack(2)
        );
        let sounds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].sound, Sfx::BackpackStore);
        assert_eq!(sounds[0].position, Vec3::new(1.0, 1.7, 2.0));

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: MoveItemRequested {
                from: CarrySlot::Pack(2),
                to: CarrySlot::Hand(Hand::Left),
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<HeldBy>(item).map(|held| held.0),
            Some(owner)
        );
        assert_eq!(
            app.world().get::<InventorySlot>(item).unwrap().slot,
            CarrySlot::Hand(Hand::Left)
        );
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .next()
                .unwrap()
                .sound,
            Sfx::BackpackTake
        );
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: MoveItemRequested {
                from: CarrySlot::Pack(0),
                to: CarrySlot::Pack(1),
            },
        });
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .next()
                .is_none(),
            "empty slots do not rummage"
        );
    }

    /// Moving onto an occupied slot swaps rather than overwrites — otherwise
    /// one of the two items would lose its place and be unreachable.
    #[test]
    fn moving_onto_an_occupied_slot_swaps_both_items() {
        let mut app = move_app();
        let owner = app
            .world_mut()
            .spawn(Chemist {
                client: ClientId::Server,
            })
            .id();
        let in_hand = app
            .world_mut()
            .spawn((
                InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(Hand::Right),
                },
                HeldBy(owner),
            ))
            .id();
        let in_pack = app
            .world_mut()
            .spawn(InventorySlot {
                owner,
                slot: CarrySlot::Pack(0),
            })
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: MoveItemRequested {
                from: CarrySlot::Hand(Hand::Right),
                to: CarrySlot::Pack(0),
            },
        });
        app.update();

        assert_eq!(
            app.world().get::<InventorySlot>(in_hand).unwrap().slot,
            CarrySlot::Pack(0)
        );
        assert!(app.world().get::<HeldBy>(in_hand).is_none());
        assert_eq!(
            app.world().get::<InventorySlot>(in_pack).unwrap().slot,
            CarrySlot::Hand(Hand::Right),
            "the displaced item takes the hand that was vacated"
        );
        assert_eq!(
            app.world().get::<HeldBy>(in_pack).map(|held| held.0),
            Some(owner)
        );
    }

    /// The slot comes off the wire. A pack index past the end must be refused
    /// rather than creating a cell nothing can ever reach.
    #[test]
    fn an_out_of_range_pack_slot_is_refused() {
        let mut app = move_app();
        let owner = app
            .world_mut()
            .spawn(Chemist {
                client: ClientId::Server,
            })
            .id();
        let item = app
            .world_mut()
            .spawn((
                InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(Hand::Right),
                },
                HeldBy(owner),
            ))
            .id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: MoveItemRequested {
                from: CarrySlot::Hand(Hand::Right),
                to: CarrySlot::Pack(BACKPACK_SLOTS + 3),
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<InventorySlot>(item).unwrap().slot,
            CarrySlot::Hand(Hand::Right),
            "the item stays where it was"
        );
    }

    /// Runs `request_move_item` once with `key` pressed and returns what it
    /// sent. No `LocalInputFrame`, so `take_action` falls back to the key.
    fn pack_key_requests(
        key: KeyCode,
        active: Hand,
        items: &[CarrySlot],
    ) -> Vec<MoveItemRequested> {
        let mut app = App::new();
        app.add_message::<MoveItemRequested>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_systems(Update, request_move_item);
        let me = app
            .world_mut()
            .spawn((
                LocalPlayer,
                crate::interaction::InteractionMode::Roaming,
                ActiveHand(active),
            ))
            .id();
        for &slot in items {
            app.world_mut().spawn(InventorySlot { owner: me, slot });
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        app.world_mut()
            .resource_mut::<Messages<MoveItemRequested>>()
            .drain()
            .collect()
    }

    /// A pack key swaps the active hand with that cell, leaving the other
    /// hand alone; with both empty there is nothing to send.
    #[test]
    fn pack_key_swaps_the_active_hand_with_its_cell() {
        let sent = pack_key_requests(
            KeyCode::Digit2,
            Hand::Left,
            &[
                CarrySlot::Hand(Hand::Left),
                CarrySlot::Hand(Hand::Right),
                CarrySlot::Pack(1),
            ],
        );
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].from, CarrySlot::Hand(Hand::Left));
        assert_eq!(sent[0].to, CarrySlot::Pack(1));

        let sent = pack_key_requests(
            KeyCode::Digit2,
            Hand::Left,
            &[CarrySlot::Hand(Hand::Right), CarrySlot::Pack(0)],
        );
        assert!(sent.is_empty(), "empty active hand and empty cell: no move");
    }

    /// With two hands, "what is this actor holding" has two answers. Verbs
    /// aimed with a mouse button must resolve the hand they were given, not
    /// whichever item the ECS happens to iterate first.
    #[test]
    fn item_in_hand_resolves_the_named_hand() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let left = world
            .spawn(InventorySlot {
                owner,
                slot: CarrySlot::Hand(Hand::Left),
            })
            .id();
        let right = world
            .spawn(InventorySlot {
                owner,
                slot: CarrySlot::Hand(Hand::Right),
            })
            .id();
        world.spawn(InventorySlot {
            owner,
            slot: CarrySlot::Pack(0),
        });

        let mut state: SystemState<Query<(Entity, &InventorySlot)>> = SystemState::new(&mut world);
        let inventory = state.get(&world).unwrap();
        assert_eq!(item_in_hand(owner, Hand::Left, &inventory), Some(left));
        assert_eq!(item_in_hand(owner, Hand::Right, &inventory), Some(right));
    }

    /// Scrolling swaps which hand acts, and swaps back.
    #[test]
    fn switching_alternates_the_active_hand() {
        let mut app = App::new();
        app.add_message::<FromClient<SwitchHandRequested>>()
            .add_systems(Update, handle_switch_hand);
        let owner = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                ActiveHand(Hand::Right),
            ))
            .id();

        for expected in [Hand::Left, Hand::Right, Hand::Left] {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: SwitchHandRequested,
            });
            app.update();
            assert_eq!(app.world().get::<ActiveHand>(owner).unwrap().0, expected);
        }
    }

    /// A first beaker in the idle hand cannot be loaded or handed over, and
    /// nothing tells a new player to scroll. Pickup fills the active hand
    /// first, then the other one.
    #[test]
    fn pickup_fills_the_active_hand_first() {
        let mut app = App::new();
        app.add_message::<FromClient<InteractRequested>>()
            .add_systems(Update, handle_pickup);
        app.world_mut().spawn((
            Chemist {
                client: ClientId::Server,
            },
            ActiveHand(Hand::Right),
        ));
        for expected in [Hand::Right, Hand::Left] {
            let beaker = app
                .world_mut()
                .spawn(Container::new(ContainerKind::Beaker))
                .id();
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: InteractRequested { target: beaker },
            });
            app.update();
            assert_eq!(
                app.world().get::<InventorySlot>(beaker).map(|s| s.slot),
                Some(CarrySlot::Hand(expected))
            );
        }
    }

    /// `Q` lets go of one thing, not everything. Dropping both hands on one
    /// keypress would make it far more destructive than it looks.
    #[test]
    fn dropping_releases_only_the_active_hand() {
        let mut app = App::new();
        app.add_message::<FromClient<DropRequested>>()
            .add_systems(Update, handle_drop);
        let owner = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                ActiveHand(Hand::Right),
                Transform::default(),
            ))
            .id();
        let kept = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Beaker),
                HeldBy(owner),
                InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(Hand::Left),
                },
            ))
            .id();
        let dropped = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Bottle),
                HeldBy(owner),
                InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: DropRequested,
        });
        app.update();

        assert!(
            app.world().get::<HeldBy>(dropped).is_none(),
            "the active hand let go"
        );
        assert!(
            app.world().get::<InventorySlot>(dropped).is_none(),
            "and gave up its place"
        );
        assert_eq!(
            app.world().get::<HeldBy>(kept).map(|held| held.0),
            Some(owner),
            "the idle hand kept hold of its beaker"
        );
    }

    /// A verb must never reach into the backpack: that is the whole privacy
    /// guarantee, and one quietly using a stowed item would break it without
    /// any test noticing.
    #[test]
    fn the_active_hand_never_reaches_into_the_backpack() {
        let mut world = World::new();
        let owner = world.spawn(ActiveHand(Hand::Right)).id();
        world.spawn(InventorySlot {
            owner,
            slot: CarrySlot::Pack(1),
        });
        let mut state: SystemState<(Query<&ActiveHand>, Query<(Entity, &InventorySlot)>)> =
            SystemState::new(&mut world);
        let (active, inventory) = state.get(&world).unwrap();
        assert_eq!(active_hand_item(owner, &active, &inventory), None);
    }

    /// The scroll wheel decides which hand acts; `active_hand_item` must
    /// follow it rather than preferring one side.
    #[test]
    fn the_active_hand_item_follows_the_active_hand() {
        for hand in Hand::ALL {
            let mut world = World::new();
            let owner = world.spawn(ActiveHand(hand)).id();
            let wanted = world
                .spawn(InventorySlot {
                    owner,
                    slot: CarrySlot::Hand(hand),
                })
                .id();
            world.spawn(InventorySlot {
                owner,
                slot: CarrySlot::Hand(hand.other()),
            });
            let mut state: SystemState<(Query<&ActiveHand>, Query<(Entity, &InventorySlot)>)> =
                SystemState::new(&mut world);
            let (active, inventory) = state.get(&world).unwrap();
            assert_eq!(
                active_hand_item(owner, &active, &inventory),
                Some(wanted),
                "{hand:?} is active, so its item is the one that acts"
            );
        }
    }

    #[test]
    fn a_beaker_that_arrives_over_the_wire_gets_its_glass() {
        // Replication carries the kind and the contents; the mesh is built
        // from the kind at each end. Before the split, glassware was given its
        // mesh at spawn time on the server only — so a joining chemist walked
        // into a lab whose beakers were all invisible, and picked them up by
        // aiming at nothing.
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .init_asset::<WorldAsset>()
            .add_systems(Startup, load_container_assets)
            .add_systems(Update, dress_containers);

        let arrived = app
            .world_mut()
            .spawn(Container::new(ContainerKind::LargeBeaker))
            .id();

        app.update();

        let visuals: Vec<_> = app
            .world_mut()
            .query::<(&ContainerVisual, &WorldAssetRoot, &ChildOf)>()
            .iter(app.world())
            .map(|(visual, _, parent)| (visual.0, parent.parent()))
            .collect();
        assert_eq!(
            visuals,
            vec![(arrived, arrived)],
            "the arriving beaker needs its authored visual child"
        );
        assert!(
            app.world().get::<Interactable>(arrived).is_some(),
            "and an unpickable one"
        );

        let mut liquids = app.world_mut().query::<&LiquidVisual>();
        let owners: Vec<Entity> = liquids
            .iter(app.world())
            .map(|liquid| liquid.container)
            .collect();
        assert_eq!(
            owners,
            vec![arrived],
            "the liquid child is what shows the other chemist what is in the beaker"
        );
    }

    #[test]
    fn dressing_happens_once_per_container() {
        // `Added` fires on arrival, not on every contents change — a beaker
        // being filled at the ChemMaster 5000 changes `Container` constantly, and
        // re-dressing would pile up a new liquid child each time.
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .init_asset::<WorldAsset>()
            .add_systems(Startup, load_container_assets)
            .add_systems(Update, dress_containers);

        let beaker = app
            .world_mut()
            .spawn(Container::new(ContainerKind::Beaker))
            .id();
        app.update();

        // Something changes the contents, as the ChemMaster 5000 would.
        let _ = app
            .world_mut()
            .get_mut::<Container>(beaker)
            .expect("beaker exists")
            .solution
            .add(chem_sim::ReagentId(0), Units::whole(10));
        app.update();
        app.update();

        let mut liquids = app.world_mut().query::<&LiquidVisual>();
        assert_eq!(liquids.iter(app.world()).count(), 1);
    }

    #[test]
    fn dressing_preserves_an_authored_interaction_label() {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .init_asset::<WorldAsset>()
            .add_systems(Startup, load_container_assets)
            .add_systems(Update, dress_containers);

        let sample = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Bottle),
                Interactable::new("Hyperzine sample — hastened"),
            ))
            .id();
        app.update();

        assert_eq!(
            app.world().get::<Interactable>(sample).unwrap().label,
            "Hyperzine sample — hastened"
        );
    }
}
