//! Persistence for the physical, authority-owned lab.
//!
//! `progress.ron` records the career. This module deliberately owns a separate
//! `world.ron`: player positions and inventories, loose items, machine-loaded
//! containers, and the exact mixtures in those containers are live world state,
//! not career totals. Keeping the formats apart lets this snapshot grow toward
//! more entity kinds without coupling every gameplay module to `ProgressSave`.

use std::collections::{BTreeMap, HashMap, VecDeque};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Kelvin, Solution, Units};
use serde::{Deserialize, Serialize};

use crate::chem_data::ChemDb;
use crate::containers::{
    all_carry_slots, ActiveHand, CarrySlot, Container, ContainerKind, Hand, HeldBy, InSlot,
    InSlotB, InSlotC, InventorySlot, Stored, BACKPACK_SLOTS,
};
use crate::labels::Label;
use crate::machines::{Machine, MachineKind, Overclock};
use crate::net::{is_authority, AccountId};
use crate::player::{Chemist, Look, PlayerAccount};
use crate::produce::{CropQuality, Produce, ProduceId};
use crate::rogue_security::Deterrent;
use crate::saves::SaveSlot;
use crate::social::{EvidenceItem, ParcelPayload, SocialParcel};
use crate::AppState;

const WORLD_FORMAT_VERSION: u32 = 14;
const AUTOSAVE_SECONDS: f32 = 2.0;

pub struct WorldStatePlugin;

/// Appearance assignment waits for a saved NPC identity to be restored.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RestorePhysicalWorld;

/// Ordering shared with default entity spawners on `OnEnter(Playing)`.
///
/// Loading must finish before the starter glassware decides whether this is a
/// fresh lab. Player/item restoration itself happens in `Update`, after the
/// authority has spawned the chemists and the asynchronous map can add machines.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldLoadSet {
    Read,
    SpawnDefaults,
}

impl Plugin for WorldStatePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PendingWorldState>()
            .init_resource::<CachedWorldState>()
            .init_resource::<WrittenWorldState>()
            .init_resource::<WorldAutosaveClock>()
            .configure_sets(
                OnEnter(AppState::Playing),
                (WorldLoadSet::Read, WorldLoadSet::SpawnDefaults).chain(),
            )
            .add_systems(
                OnEnter(AppState::Playing),
                load_world.in_set(WorldLoadSet::Read).run_if(is_authority),
            )
            .add_systems(
                Update,
                (
                    restore_lobby_players,
                    restore_placed_items,
                    restore_accepted_orders,
                    restore_physical_world
                        .in_set(RestorePhysicalWorld)
                        .after(crate::crew::start_crew_at_their_department),
                )
                    .chain()
                    .run_if(in_state(AppState::Playing))
                    .run_if(is_authority),
            )
            .add_systems(
                PostUpdate,
                (capture_world_cache, autosave_world)
                    .chain()
                    .run_if(in_state(AppState::Playing))
                    .run_if(is_authority),
            )
            .add_systems(
                Last,
                flush_world
                    .run_if(on_message::<AppExit>)
                    .run_if(is_authority),
            )
            .add_systems(
                OnExit(AppState::Playing),
                flush_world
                    .before(crate::session::clear_session_state)
                    .run_if(is_authority),
            );
    }
}

#[derive(Resource)]
struct WorldAutosaveClock(Timer);

impl Default for WorldAutosaveClock {
    fn default() -> Self {
        Self(Timer::from_seconds(AUTOSAVE_SECONDS, TimerMode::Repeating))
    }
}

/// Last complete in-memory snapshot. Captured every authority frame, while the
/// signed disk file is throttled; quitting can therefore flush the exact last
/// simulated frame without depending on whether entity teardown runs first.
#[derive(Resource, Default)]
struct CachedWorldState(Option<WorldSave>);

/// Last snapshot handed to the recoverable writer. Temperatures and player
/// positions can change often, but an idle lab should not fsync an identical
/// signed file every two seconds.
#[derive(Resource, Default)]
struct WrittenWorldState(Option<WorldSave>);

/// The unread portion of a loaded snapshot.
///
/// Guest state stays queued when a save opens with only the host connected. A
/// returning lobby member receives the next saved guest slot when their chemist
/// is created. Pending entries are also folded into autosaves, so merely waiting
/// for a guest or the map cannot erase their inventory or a slotted beaker.
#[derive(Resource, Default)]
pub struct PendingWorldState {
    loaded_from_disk: bool,
    write_blocked: bool,
    players: VecDeque<PlayerSave>,
    placed: Vec<PlacedItemSave>,
    accepted: Vec<AcceptedOrderSave>,
    crew: Vec<CrewSave>,
    machines: Vec<MachineSave>,
}

impl PendingWorldState {
    /// Whether a saved vessel is still waiting to go into this bench socket.
    pub(crate) fn has_pending_bench_vessel(
        &self,
        position: Vec3,
        id: Option<&crate::lab::MachineSpotId>,
        socket: crate::bench::BenchSocket,
    ) -> bool {
        self.placed.iter().any(|saved| {
            matches!(&saved.placement,
            PlacementSave::Machine {
                machine,
                slot: MachineSlot::Bench(saved_socket) | MachineSlot::FixedBenchFeed(saved_socket),
            }
                if *saved_socket == socket
                    && machine.matches(MachineKind::SynthesisBench, position, id, 0.01))
        })
    }

    pub(crate) fn has_medical_stock_orders(&self) -> bool {
        self.accepted
            .iter()
            .any(|saved| matches!(saved.remedy, Some(crate::orders::Remedy::Stock(_))))
            || self
                .placed
                .iter()
                .any(|saved| matches!(saved.placement, PlacementSave::MedicalStock { .. }))
    }

    pub fn loaded_from_disk(&self) -> bool {
        self.loaded_from_disk
    }

    /// Inventory is dropped by the disconnect handler; retain the person's
    /// condition so reconnecting cannot replace an injured body with a fresh one.
    pub(crate) fn remember_departing_player(
        &mut self,
        account: AccountId,
        transform: &Transform,
        yaw: f32,
        body: &crate::body::Body,
        blood: &crate::body::Bloodstream,
        db: &ChemDb,
    ) {
        self.players.retain(|saved| saved.account != Some(account));
        self.players.push_back(PlayerSave {
            account: Some(account),
            host: false,
            position: transform.translation.to_array(),
            yaw,
            active_hand: Hand::Right,
            items: Vec::new(),
            physical: Some(PhysicalSave::capture(body, blood, db)),
        });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct WorldSave {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    players: Vec<PlayerSave>,
    #[serde(default)]
    placed: Vec<PlacedItemSave>,
    #[serde(default)]
    security: crate::security_case::SecurityCaseState,
    /// Orders the player has already accepted, and the crew waiting on them.
    #[serde(default)]
    accepted: Vec<AcceptedOrderSave>,
    #[serde(default)]
    crew: Vec<CrewSave>,
    #[serde(default)]
    appearances: HashMap<String, crate::crew::CrewAppearance>,
    /// Every chemist who has ever built a look in this save, present or not.
    #[serde(default)]
    looks: BTreeMap<AccountId, crate::crew::CrewAppearance>,
    #[serde(default)]
    machines: Vec<MachineSave>,
}

/// The saved looks alone, for the menu and the Steam lobby, which run before
/// `load_world`. Missing or unreadable reads as "nobody has one yet".
pub fn saved_looks(slot: &SaveSlot) -> BTreeMap<AccountId, crate::crew::CrewAppearance> {
    looks_at(&slot.world_path())
}

fn looks_at(path: &std::path::Path) -> BTreeMap<AccountId, crate::crew::CrewAppearance> {
    #[derive(Deserialize)]
    struct LooksOnly {
        #[serde(default)]
        looks: BTreeMap<AccountId, crate::crew::CrewAppearance>,
    }
    crate::saves::read_slot_text(path)
        .and_then(|text| ron::from_str::<LooksOnly>(&text).ok())
        .map(|save| save.looks)
        .unwrap_or_default()
}

impl WorldSave {
    fn remove_retired_items(&mut self) {
        self.placed.retain(|placed| !placed.item.is_retired());
        for player in &mut self.players {
            player.items.retain(|item| !item.item.is_retired());
        }
    }

    /// The hall's two Mixing Chamber spots are gone (a bench and the packager
    /// in Analysis replaced them). Whatever stood in one is set down on the
    /// floor in front of where it was, rather than waiting forever for it.
    fn release_retired_machine_slots(&mut self) {
        for placed in &mut self.placed {
            let PlacementSave::Machine { machine, .. } = &placed.placement else {
                continue;
            };
            if machine.kind != MachineKind::Packager
                || !matches!(machine.id.as_deref(), Some("mixer.a" | "mixer.b"))
            {
                continue;
            }
            let lift = match &placed.item {
                ItemSave::Container(c) | ItemSave::EvidenceContainer { container: c, .. } => {
                    c.kind.dimensions().1 * 0.5
                }
                _ => 0.06,
            };
            let at = Vec3::from_array(machine.position);
            placed.transform =
                TransformSave::from_transform(&Transform::from_xyz(at.x, lift, at.z + 1.0));
            placed.placement = PlacementSave::World;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PhysicalSave {
    body: crate::body::Body,
    blood: crate::body::Bloodstream,
    reagent_keys: Vec<String>,
}
impl PhysicalSave {
    fn capture(body: &crate::body::Body, blood: &crate::body::Bloodstream, db: &ChemDb) -> Self {
        Self {
            body: *body,
            blood: blood.clone(),
            reagent_keys: db.reagents.iter().map(|r| r.key.clone()).collect(),
        }
    }
    fn restore(mut self, db: &ChemDb) -> (crate::body::Body, crate::body::Bloodstream) {
        self.blood.0.remap_reagents(|id| {
            self.reagent_keys
                .get(id.0 as usize)
                .and_then(|key| db.reagents.id_of(key))
        });
        (self.body, self.blood)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CrewSave {
    name: String,
    #[serde(default)]
    appearance: Option<crate::crew::CrewAppearance>,
    transform: TransformSave,
    physical: Option<PhysicalSave>,
    route: Option<crate::crew::CrewRouteSave>,
    at_counter: Option<crate::lab::DeliveryLane>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct MachineSave {
    #[serde(default)]
    bench: Option<crate::bench::BenchState>,
    /// Absent in saves from before the packager kept stock; those keep the
    /// starting stock the machine spawned with.
    #[serde(default)]
    packaging: Option<crate::machines::ContainerStock>,
    #[serde(default)]
    manufacturing: crate::knowledge::mastery::ManufacturingBatch,
    locator: MachineLocator,
    buffer: Option<Solution>,
    reagent_keys: Vec<String>,
    dispense: Option<Units>,
    disabled_for: f32,
    thermostat: Option<crate::machines::Thermostat>,
}

/// One accepted order and the crew member who made it.
///
/// Only *accepted* orders are kept. A `PendingOrder` is a visit that has not
/// become a commitment yet — its crew member would have come back on the
/// arrival clock anyway — but an accepted order is work the player agreed to,
/// and dropping it on quit silently voids a delivery they were mid-way through.
///
/// The order reuses the roster spawn path; the physical snapshot then restores
/// that crew member's location and navigation intent. Older saves without a
/// crew snapshot retain the arrival-path fallback. Waypoints remain derived.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct AcceptedOrderSave {
    name: String,
    role: String,
    /// Reagent key, not `ReagentId` — positional ids are fine on the wire but
    /// too brittle for a file that outlives a build. Same reasoning as
    /// [`ContainerSave`].
    reagent: String,
    specific: bool,
    #[serde(default)]
    minimum_purity: f32,
    amount_raw: i32,
    plea: String,
    patience: f32,
    #[serde(default)]
    waited: f32,
    context: crate::order_intake::RequestContext,
    sequence: u64,
    #[serde(default)]
    remedy: Option<crate::orders::Remedy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preferred_form: Option<ContainerKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stock_request: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PlayerSave {
    /// Stable account owner. Version-one saves do not have this and use the
    /// legacy host/join-order fallback once before the next autosave migrates
    /// them.
    #[serde(default)]
    account: Option<AccountId>,
    /// Version-one migration hint only.
    #[serde(default)]
    host: bool,
    position: [f32; 3],
    #[serde(default)]
    yaw: f32,
    /// Which visible hand acts after loading. Older saves default to right,
    /// matching the player spawn default and the legacy hotbar migration.
    #[serde(default)]
    active_hand: Hand,
    #[serde(default)]
    items: Vec<InventoryItemSave>,
    #[serde(default)]
    physical: Option<PhysicalSave>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct InventoryItemSave {
    /// Legacy flat hotbar cell, `0..4`. Retained only so a save written before
    /// hands existed still loads — [`InventoryItemSave::carry_slot`] reads it
    /// when `carry` is absent. Never written again.
    #[serde(default)]
    slot: u8,
    #[serde(default)]
    active: bool,
    /// Where this item is carried. Absent in saves written before the backpack
    /// existed; see [`InventoryItemSave::carry_slot`].
    #[serde(default)]
    carry: Option<CarrySlot>,
    item: ItemSave,
}

impl InventoryItemSave {
    /// Where this item should end up on load.
    ///
    /// A pre-backpack save only knew four equal cells and which one was
    /// selected. The selected cell becomes the right hand — that is the item
    /// the player was actually holding — and the rest fill the backpack in
    /// order, which is the closest honest translation of "carried, but not in
    /// view". Anything beyond the pack's capacity is dropped rather than
    /// silently stacked.
    fn carry_slot(&self) -> Option<CarrySlot> {
        if let Some(carry) = self.carry {
            return carry.is_valid().then_some(carry);
        }
        if self.active {
            return Some(CarrySlot::Hand(Hand::Right));
        }
        // Cells before the active one keep their index; the active cell is
        // gone from the pack, so later ones shuffle down into the gap.
        let pack = self.slot.min(BACKPACK_SLOTS.saturating_sub(1));
        (pack < BACKPACK_SLOTS).then_some(CarrySlot::Pack(pack))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PlacedItemSave {
    transform: TransformSave,
    #[serde(default)]
    placement: PlacementSave,
    item: ItemSave,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
enum PlacementSave {
    #[default]
    World,
    Machine {
        machine: MachineLocator,
        slot: MachineSlot,
    },
    ReportOutput {
        machine: MachineLocator,
    },
    MedicalStock {
        carrier: String,
        need: crate::orders::Need,
        #[serde(default)]
        supplier: Option<AccountId>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct MachineLocator {
    kind: MachineKind,
    position: [f32; 3],
    /// Authored identity survives room-layout changes. Positional saves remain
    /// readable, including the two Medical placements moved before ids were saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

impl MachineLocator {
    fn matches(
        &self,
        kind: MachineKind,
        at: Vec3,
        id: Option<&crate::lab::MachineSpotId>,
        tolerance_squared: f32,
    ) -> bool {
        if self.kind != kind {
            return false;
        }
        if let Some(wanted) = &self.id {
            return id.is_some_and(|id| &id.0 == wanted);
        }
        let old = Vec3::from_array(self.position);
        let legacy_id = match kind {
            MachineKind::Locker if old.distance_squared(Vec3::new(-11.75, 0.85, -0.95)) < 0.01 => {
                Some("locker.shared")
            }
            MachineKind::SupplyIntake
                if old.distance_squared(Vec3::new(-20.5, 0.85, -1.5)) < 0.01 =>
            {
                Some("medical.supply_intake")
            }
            _ => None,
        };
        if let (Some(wanted), Some(id)) = (legacy_id, id) {
            return id.0 == wanted;
        }
        at.distance_squared(old) < tolerance_squared
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum MachineSlot {
    Primary,
    Secondary,
    PackagerStaging,
    Tertiary,
    Stored,
    Bench(crate::bench::BenchSocket),
    /// A stock tank's bay on the glassware rack's manifold.
    Tank(u8),
    /// Fluid in a fixed feed vessel. Older snapshots stored removable glassware.
    FixedBenchFeed(crate::bench::BenchSocket),
    Donation(u8),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum ItemSave {
    ArmedCharge {
        item: Box<ItemSave>,
        remaining: f32,
        owner: Option<AccountId>,
    },
    Report(crate::analysis_reports::AnalysisReport),
    Annotated {
        item: Box<ItemSave>,
        label: Option<String>,
        sample: Option<u64>,
        #[serde(default)]
        case_sample: Option<u64>,
        #[serde(default)]
        custody: Option<u64>,
        /// A printed report clipped to this container.
        #[serde(default)]
        clipped: Option<crate::analysis_reports::AnalysisReport>,
        /// What analysing a found sample will say about it.
        #[serde(default)]
        findings: Option<crate::analysis_reports::SampleFindings>,
    },
    Container(ContainerSave),
    EvidenceContainer {
        container: ContainerSave,
        evidence: EvidenceItem,
    },
    SocialParcel {
        public: SocialParcel,
        payload: ParcelPayload,
    },
    /// A save from before crop quality loads its plants at `Good`.
    Produce(ProduceId, #[serde(default)] CropQuality),
    Deterrent {
        charges: u32,
    },
    Overclock {
        charges: u32,
    },
    MeleeWeapon(crate::combat::MeleeKind),
    /// The replacement Spy's objective, once loose. The world snapshot is its
    /// sole owner from then on; `spy::SpyState` only records that it is here.
    AssayCartridge {
        campaign: u64,
    },
    /// The Changeling's containment case, empty until it is used and gone
    /// with the organism after.
    ContainmentCase {
        campaign: u64,
    },
    /// A bench module kit from before modules were fitted on purchase. The
    /// purchase already counts, so the kit is dropped on load.
    BenchModule(crate::bench::BenchModuleKind),
    /// A packager carton from when they were posted. Restocking now shelves
    /// the empties on purchase, so one in an older save is dropped on load.
    #[serde(skip_serializing)]
    Carton(serde::de::IgnoredAny),
}

impl ItemSave {
    fn is_retired(&self) -> bool {
        match self {
            Self::Container(container) | Self::EvidenceContainer { container, .. } => {
                container.kind.is_ph_paper()
            }
            Self::Annotated { item, .. } | Self::ArmedCharge { item, .. } => item.is_retired(),
            Self::BenchModule(_) | Self::Carton(_) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ContainerSave {
    #[serde(default)]
    agitation: Vec<String>,
    #[serde(default)]
    manufacturing: crate::knowledge::mastery::ManufacturingBatch,
    kind: ContainerKind,
    solution: SolutionSave,
    #[serde(default)]
    label: Option<String>,
    /// Accounts that loaded this container and so know what is in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    loaded_by: Vec<AccountId>,
}

/// Key-based solution data keeps a beaker meaningful if reagent ordering moves
/// between builds. Raw `Solution` serialization uses positional `ReagentId`s,
/// which is correct on the network but too brittle for a long-lived save file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SolutionSave {
    #[serde(default = "ambient_kelvin")]
    temperature: f32,
    #[serde(default)]
    reagents: Vec<ReagentPortionSave>,
}

fn ambient_kelvin() -> f32 {
    Kelvin::AMBIENT.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ReagentPortionSave {
    key: String,
    amount_raw: i32,
    #[serde(default = "full_purity")]
    purity: f32,
    #[serde(default = "neutral_ph")]
    ph: f32,
}

fn full_purity() -> f32 {
    1.0
}

fn neutral_ph() -> f32 {
    7.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct TransformSave {
    translation: [f32; 3],
    rotation: [f32; 4],
}

impl TransformSave {
    fn from_transform(transform: &Transform) -> Self {
        Self {
            translation: transform.translation.to_array(),
            rotation: transform.rotation.to_array(),
        }
    }

    fn into_transform(self) -> Transform {
        Transform::from_translation(Vec3::from_array(self.translation))
            .with_rotation(Quat::from_array(self.rotation).normalize())
    }
}

impl ContainerSave {
    fn from_live(container: &Container, label: Option<&Label>, db: &ChemDb) -> Self {
        let reagents = container
            .solution
            .iter()
            .map(|(id, amount)| ReagentPortionSave {
                key: db.reagents.get(id).key.clone(),
                amount_raw: amount.raw(),
                purity: container.solution.purity_of(id),
                ph: container.solution.reagent_ph(id),
            })
            .collect();
        Self {
            agitation: Vec::new(),
            manufacturing: crate::knowledge::mastery::ManufacturingBatch::default(),
            kind: container.kind,
            solution: SolutionSave {
                temperature: container.solution.temperature.0,
                reagents,
            },
            label: label.map(|label| label.0.clone()),
            loaded_by: Vec::new(),
        }
    }

    fn into_live(self, db: &ChemDb) -> (Container, Option<Label>) {
        let mut solution = Solution::new(self.kind.capacity());
        solution.temperature = Kelvin(self.solution.temperature.max(0.0));
        for portion in self.solution.reagents {
            let Some(id) = db.reagents.id_of(&portion.key) else {
                warn!("saved container contains unknown reagent '{}'", portion.key);
                continue;
            };
            let overflow = solution.add_profiled(
                id,
                Units::from_raw(portion.amount_raw.max(0)),
                portion.purity,
                portion.ph,
            );
            if overflow.is_positive() {
                warn!(
                    "saved {} contained more than its capacity; discarded {:.2}u",
                    self.kind.label(),
                    overflow.as_f32()
                );
            }
        }
        (
            Container {
                kind: self.kind,
                solution,
            },
            self.label.map(Label),
        )
    }
}

fn load_world(mut commands: Commands, slot: Option<Res<SaveSlot>>) {
    // Never let a rapid load-then-exit write the previous session's cached
    // entities into the newly selected slot before its first Update.
    commands.insert_resource(CachedWorldState::default());
    commands.insert_resource(WrittenWorldState::default());
    commands.insert_resource(WorldAutosaveClock::default());
    commands.insert_resource(crate::security_case::SecurityCaseState::default());
    commands.insert_resource(crate::crew::appearance::AppearanceRoster::default());
    commands.insert_resource(crate::player::PlayerLooks::default());
    let Some(slot) = slot else {
        commands.insert_resource(PendingWorldState::default());
        return;
    };
    let path = slot.world_path();
    let Some(text) = crate::saves::read_slot_text(&path) else {
        commands.insert_resource(PendingWorldState::default());
        return;
    };
    match ron::from_str::<WorldSave>(&text) {
        Ok(mut save) => {
            if save.version > WORLD_FORMAT_VERSION {
                warn!(
                    "ignoring {} written by newer world format {}",
                    path.display(),
                    save.version
                );
                commands.insert_resource(PendingWorldState {
                    write_blocked: true,
                    ..default()
                });
                return;
            }
            save.remove_retired_items();
            save.release_retired_machine_slots();
            for crew in &save.crew {
                if let Some(appearance) = crew.appearance {
                    save.appearances
                        .entry(crew.name.clone())
                        .or_insert(appearance);
                }
            }
            commands.insert_resource(crate::crew::appearance::AppearanceRoster(save.appearances));
            commands.insert_resource(crate::player::PlayerLooks(save.looks));
            commands.insert_resource(save.security);
            commands.insert_resource(PendingWorldState {
                loaded_from_disk: true,
                write_blocked: false,
                players: save.players.into(),
                placed: save.placed,
                accepted: save.accepted,
                crew: save.crew,
                machines: save.machines,
            });
        }
        Err(error) => {
            warn!("ignoring unreadable {}: {error}", path.display());
            commands.insert_resource(PendingWorldState {
                write_blocked: true,
                ..default()
            });
        }
    }
}

fn restore_lobby_players(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut pending: ResMut<PendingWorldState>,
    added: Query<(Entity, &PlayerAccount, &Chemist), Added<PlayerAccount>>,
    mut players: Query<(&mut Transform, &mut Look)>,
) {
    let mut arrivals: Vec<(Entity, AccountId, bool)> = added
        .iter()
        .map(|(entity, account, chemist)| (entity, account.0, chemist.client == ClientId::Server))
        .collect();
    arrivals.sort_by_key(|(_, _, host)| !*host);

    for (entity, account, host) in arrivals {
        let index = pending
            .players
            .iter()
            .position(|saved| saved.account == Some(account))
            .or_else(|| {
                pending
                    .players
                    .iter()
                    .position(|saved| saved.account.is_none() && saved.host == host)
            })
            .or_else(|| {
                (!host).then(|| {
                    pending
                        .players
                        .iter()
                        .position(|saved| saved.account.is_none())
                })?
            });
        let Some(index) = index else {
            continue;
        };
        let Some(saved) = pending.players.remove(index) else {
            continue;
        };
        let Ok((mut transform, mut look)) = players.get_mut(entity) else {
            continue;
        };
        transform.translation = Vec3::from_array(saved.position);
        transform.rotation = Quat::from_rotation_y(saved.yaw);
        look.yaw = saved.yaw;
        commands
            .entity(entity)
            .insert(ActiveHand(saved.active_hand));
        if let Some(physical) = saved.physical {
            commands.entity(entity).insert(physical.restore(&db));
        }
        let player_position = transform.translation;
        let mut claimed: Vec<CarrySlot> = Vec::new();
        for inventory in saved.items {
            let Some(slot) = inventory.carry_slot() else {
                continue;
            };
            // A hand-written or migrated save can name one place twice. Give
            // the loser the next free slot rather than overwriting a cell and
            // losing an item outright.
            let slot = if claimed.contains(&slot) {
                let Some(free) = all_carry_slots().find(|slot| !claimed.contains(slot)) else {
                    continue;
                };
                free
            } else {
                slot
            };
            claimed.push(slot);
            let item = spawn_item(
                &mut commands,
                inventory.item,
                Transform::from_translation(player_position),
                &db,
            );
            let mut entity_commands = commands.entity(item);
            entity_commands.insert(InventorySlot {
                owner: entity,
                slot,
            });
            if slot.is_hand() {
                entity_commands.insert(HeldBy(entity));
            }
        }
    }
}

#[derive(Component)]
struct SavedChargeOwner(AccountId);

/// Loaders read from a save whose accounts have not joined yet.
#[derive(Component)]
struct SavedLoaders(Vec<AccountId>);

fn restore_physical_world(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut pending: ResMut<PendingWorldState>,
    accounts: Query<(Entity, &PlayerAccount)>,
    mut charges: Query<(
        Entity,
        &SavedChargeOwner,
        &mut crate::containers::ArmedCharge,
    )>,
    mut loaders: Query<(Entity, &mut SavedLoaders, &Container)>,
    posts: Option<Res<crate::crew::CrewPosts>>,
    departments: Option<Res<crate::crew::Departments>>,
    mut crew: Query<(Entity, &crate::crew::CrewMember, &mut Transform), Without<Machine>>,
    mut machines: Query<
        (
            Entity,
            &mut Machine,
            &Transform,
            Option<&crate::lab::MachineSpotId>,
        ),
        Without<crate::crew::CrewMember>,
    >,
) {
    for (entity, owner, mut charge) in &mut charges {
        if let Some((player, _)) = accounts.iter().find(|(_, account)| account.0 == owner.0) {
            charge.owner = player;
            commands.entity(entity).remove::<SavedChargeOwner>();
        }
    }
    for (entity, mut saved, container) in &mut loaders {
        saved.0.retain(|wanted| {
            let Some((player, _)) = accounts.iter().find(|(_, account)| account.0 == *wanted)
            else {
                return true;
            };
            crate::containers::note_loader(&mut commands, entity, player);
            false
        });
        if saved.0.is_empty() || container.solution.is_empty() {
            commands.entity(entity).remove::<SavedLoaders>();
        }
    }
    pending.crew.retain(|saved| {
        let Some((entity, member, mut transform)) = crew
            .iter_mut()
            .find(|(_, member, _)| member.name == saved.name)
        else {
            return true;
        };
        *transform = saved.transform.into_transform();
        if let Some(appearance) = saved.appearance {
            commands.entity(entity).insert(appearance);
        }
        if let Some(route) = &saved.route {
            commands.entity(entity).insert(route.restore_resident(
                transform.translation,
                departments.as_deref().and_then(|d| d.home(&member.role)),
                posts.as_deref().and_then(|p| p.work(&member.name)),
            ));
        } else {
            commands.entity(entity).remove::<crate::crew::CrewRoute>();
        }
        if let Some(lane) = saved.at_counter {
            commands.entity(entity).insert(crate::crew::AtCounter(lane));
        } else {
            commands.entity(entity).remove::<crate::crew::AtCounter>();
        }
        commands
            .entity(entity)
            .remove::<crate::crew::NeedsDepartmentPlacement>();
        if let Some(physical) = saved.physical.clone() {
            commands.entity(entity).insert(physical.restore(&db));
        }
        false
    });
    pending.machines.retain(|saved| {
        let Some((entity, mut machine, _, _)) =
            machines.iter_mut().find(|(_, machine, transform, id)| {
                saved
                    .locator
                    .matches(machine.kind, transform.translation, *id, 0.01)
            })
        else {
            return true;
        };
        machine.disabled_for = saved.disabled_for;
        if let Some(bench) = &saved.bench {
            commands.entity(entity).insert(bench.clone());
        }
        if let Some(stock) = &saved.packaging {
            commands.entity(entity).insert(stock.clone());
        }
        commands.entity(entity).insert(saved.manufacturing.clone());
        if let Some(thermostat) = saved.thermostat {
            commands.entity(entity).insert(thermostat);
        }
        // Old Analyzer saves can still contain rejected liquid. A restored
        // Analyzer has no reservoir, while its slotted vessel restores below.
        if let Some(mut buffer) = saved.buffer.as_ref()
            .filter(|_| machine.kind != MachineKind::Analyzer).cloned()
        {
            buffer.remap_reagents(|id| {
                saved
                    .reagent_keys
                    .get(id.0 as usize)
                    .and_then(|key| db.reagents.id_of(key))
            });
            commands
                .entity(entity)
                .insert(crate::machines::Buffer(buffer));
        }
        if let Some(amount) = saved.dispense {
            commands
                .entity(entity)
                .insert(crate::machines::DispenseAmount(amount));
        }
        false
    });
}

fn restore_placed_items(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut pending: ResMut<PendingWorldState>,
    machines: Query<(
        Entity,
        &Machine,
        &Transform,
        Option<&crate::lab::MachineSpotId>,
    )>,
    crew: Query<&crate::crew::CrewMember>,
    accounts: Query<(Entity, &PlayerAccount)>,
    mut residents: crate::crew::AvailableResidents,
    spots: Option<Res<crate::utility_ai::UtilitySpots>>,
) {
    let mut waiting = Vec::new();
    for saved in std::mem::take(&mut pending.placed) {
        if let PlacementSave::MedicalStock {
            carrier,
            need,
            supplier,
        } = &saved.placement
        {
            if spots
                .as_ref()
                .is_none_or(|spots| spots.get("medical.aid_intake").is_none())
            {
                waiting.push(saved);
                continue;
            }
            let Some(member) = crew.iter().find(|member| &member.name == carrier) else {
                waiting.push(saved);
                continue;
            };
            let Some(holder) = crate::crew::recall_resident_for_order(
                &mut commands,
                &mut residents,
                &member.name,
                &member.role,
                0.0,
            ) else {
                waiting.push(saved);
                continue;
            };
            let giver = supplier.and_then(|id| {
                accounts
                    .iter()
                    .find(|(_, account)| account.0 == id)
                    .map(|(entity, _)| entity)
            });
            let (need, supplier) = (*need, *supplier);
            let item = spawn_item(
                &mut commands,
                saved.item,
                saved.transform.into_transform(),
                &db,
            );
            crate::orders::carry_medical_stock(&mut commands, holder, item, need, giver, supplier);
            continue;
        }
        let relation = match &saved.placement {
            PlacementSave::World => None,
            PlacementSave::MedicalStock { .. } => unreachable!("handled above"),
            PlacementSave::Machine { machine, .. } | PlacementSave::ReportOutput { machine } => {
                let target = machines
                    .iter()
                    .filter(|(_, state, transform, id)| {
                        machine.matches(state.kind, transform.translation, *id, 1.0)
                    })
                    .min_by(|(_, _, left, _), (_, _, right, _)| {
                        left.translation
                            .distance_squared(Vec3::from_array(machine.position))
                            .total_cmp(
                                &right
                                    .translation
                                    .distance_squared(Vec3::from_array(machine.position)),
                            )
                    })
                    .map(|(entity, _, _, _)| {
                        (
                            entity,
                            match &saved.placement {
                                PlacementSave::Machine { slot, .. } => Some(*slot),
                                _ => None,
                            },
                        )
                    });
                let Some(target) = target else {
                    waiting.push(saved);
                    continue;
                };
                Some(target)
            }
        };
        let item = spawn_item(
            &mut commands,
            saved.item,
            saved.transform.into_transform(),
            &db,
        );
        let relation = relation.filter(|(machine, slot)| {
            let packager = machines
                .get(*machine)
                .is_ok_and(|(_, state, _, _)| state.kind == MachineKind::Packager);
            match slot {
                Some(MachineSlot::Secondary) => !packager,
                Some(MachineSlot::PackagerStaging) => packager,
                _ => true,
            }
        });
        if let Some((machine, slot)) = relation {
            match slot {
                Some(MachineSlot::Primary) => commands.entity(item).insert(InSlot(machine)),
                Some(MachineSlot::Secondary) => commands.entity(item).insert(InSlotB(machine)),
                Some(MachineSlot::PackagerStaging) => {
                    commands.entity(item).insert(InSlotB(machine))
                }
                Some(MachineSlot::Tertiary) => commands.entity(item).insert(InSlotC(machine)),
                Some(MachineSlot::Stored) => commands.entity(item).insert(Stored(machine)),
                Some(MachineSlot::Donation(slot)) => commands
                    .entity(item)
                    .insert((Stored(machine), crate::machines::DonationSlot(slot))),
                Some(MachineSlot::Bench(socket)) => {
                    if socket.is_feed() {
                        commands.entity(item).insert(crate::bench::LegacyFeedVessel);
                    }
                    commands.entity(item).insert(crate::bench::InBench {
                        bench: machine,
                        socket,
                    })
                }
                Some(MachineSlot::FixedBenchFeed(socket)) => {
                    commands.entity(item).insert(crate::bench::InBench {
                        bench: machine,
                        socket,
                    })
                }
                Some(MachineSlot::Tank(bay)) => commands
                    .entity(item)
                    .insert(crate::machines::tanks::StockTank { rack: machine, bay }),
                None => commands
                    .entity(item)
                    .insert(crate::analysis_reports::ReportOutput(machine)),
            };
        }
    }
    pending.placed = waiting;
}

/// Walks the crew back in for every order the player had already accepted.
///
/// Runs every frame while anything is still waiting, exactly like
/// [`restore_placed_items`]: the roster asset and the station's residents both
/// arrive asynchronously, so the first frames of a session usually cannot
/// place anybody yet. A name missing from the roster is dropped rather than
/// retried forever — that is a content change between builds, not a wait.
fn restore_accepted_orders(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut pending: ResMut<PendingWorldState>,
    station: Option<Res<crate::orders::StationData>>,
    mut intake: Option<ResMut<crate::order_intake::IntakeState>>,
    mut residents: crate::crew::AvailableResidents,
) {
    if pending.accepted.is_empty() {
        return;
    }
    let Some(station) = station else {
        return;
    };

    let mut waiting = Vec::new();
    for (lane, saved) in std::mem::take(&mut pending.accepted)
        .into_iter()
        .enumerate()
    {
        let Some(crew_def) = station.crew.iter().find(|def| def.name == saved.name) else {
            warn!(
                "saved order for unknown crew member '{}' was dropped",
                saved.name
            );
            continue;
        };
        let Some(reagent) = db.reagents.id_of(&saved.reagent) else {
            warn!(
                "saved order for unknown reagent '{}' was dropped",
                saved.reagent
            );
            continue;
        };
        let Some(crew) = crate::crew::recall_or_spawn_crew_member(
            &mut commands,
            &mut residents,
            crew_def,
            lane as f32 * 0.95,
        ) else {
            // That body exists but is busy or down this frame. Try again next.
            waiting.push(saved);
            continue;
        };

        let order = crate::orders::Order {
            reagent,
            specific: saved.specific,
            minimum_purity: saved.minimum_purity,
            amount: Units::from_raw(saved.amount_raw),
            plea: saved.plea.clone(),
            patience: saved.patience,
            waited: saved.waited,
            remedy: saved.remedy,
            preferred_form: saved.preferred_form,
        };
        if let Some(intake) = intake.as_mut() {
            intake.resume_after(saved.context.id, saved.sequence);
        }
        if let Some(request) = &saved.stock_request {
            commands
                .entity(crew)
                .insert(crate::orders::RetainsDelivery {
                    request: request.clone(),
                });
        }
        // A department's counter request keeps its claim on its arc. Saves
        // from before the step was recorded come back as ordinary orders.
        if let (crate::order_intake::RequestSource::Counter, Some(campaign), Some(step)) = (
            saved.context.source,
            saved.context.campaign,
            saved.context.step,
        ) {
            commands
                .entity(crew)
                .insert(crate::orders::CounterOrder { campaign, step });
        }
        commands.entity(crew).insert((
            crate::interaction::Interactable::new(format!(
                "{} — hand over {}",
                saved.name,
                crate::order_intake::requirements(&order, &db)
            )),
            order,
            crate::order_intake::AcceptedOrder {
                sequence: saved.sequence,
            },
            saved.context,
        ));
    }
    pending.accepted = waiting;
}

fn spawn_item(
    commands: &mut Commands,
    saved: ItemSave,
    transform: Transform,
    db: &ChemDb,
) -> Entity {
    if let ItemSave::ArmedCharge {
        item,
        remaining,
        owner,
    } = saved
    {
        let entity = spawn_item(commands, *item, transform, db);
        // An absent owner cannot stall a live fuse. The charge itself is a
        // valid replicated attribution fallback until its account reconnects.
        commands
            .entity(entity)
            .insert(crate::containers::ArmedCharge {
                remaining_secs: remaining,
                owner: entity,
            });
        if let Some(owner) = owner {
            commands.entity(entity).insert(SavedChargeOwner(owner));
        }
        return entity;
    }
    if let ItemSave::Annotated {
        item,
        label,
        sample,
        case_sample,
        custody,
        clipped,
        findings,
    } = saved
    {
        let entity = spawn_item(commands, *item, transform, db);
        if let Some(findings) = findings {
            commands.entity(entity).insert(findings);
        }
        if let Some(report) = clipped {
            commands
                .entity(entity)
                .insert(crate::analysis_reports::ClippedReport(report));
        }
        if let Some(label) = label {
            commands.entity(entity).insert(Label(label));
        }
        if let Some(sample) = sample {
            commands
                .entity(entity)
                .insert(crate::analysis_reports::SampleId(sample));
        }
        if let Some(case) = case_sample {
            commands
                .entity(entity)
                .insert(crate::security_case::CaseSample(case));
        }
        if let Some(case) = custody {
            commands
                .entity(entity)
                .insert(crate::security_case::CaseCustody(case));
        }
        return entity;
    }
    let mut entity = commands.spawn((transform, Replicated, crate::until_we_leave_the_lab()));
    match saved {
        ItemSave::Annotated { .. } | ItemSave::ArmedCharge { .. } => unreachable!(),
        ItemSave::Report(report) => {
            entity.insert((
                report,
                crate::interaction::Interactable::new("Analysis report"),
                Visibility::default(),
            ));
        }
        ItemSave::Container(mut saved) => {
            entity.insert(saved.manufacturing.clone());
            if !saved.agitation.is_empty() {
                entity.insert(crate::bench::BenchAgitation(
                    db.reactions.restore_activation(&saved.agitation),
                ));
            }
            let loaders = std::mem::take(&mut saved.loaded_by);
            if !loaders.is_empty() {
                entity.insert(SavedLoaders(loaders));
            }
            let (container, label) = saved.into_live(db);
            entity.insert(container);
            if let Some(label) = label {
                entity.insert(label);
            }
        }
        ItemSave::EvidenceContainer {
            mut container,
            evidence,
        } => {
            entity.insert(container.manufacturing.clone());
            if !container.agitation.is_empty() {
                entity.insert(crate::bench::BenchAgitation(
                    db.reactions.restore_activation(&container.agitation),
                ));
            }
            let loaders = std::mem::take(&mut container.loaded_by);
            if !loaders.is_empty() {
                entity.insert(SavedLoaders(loaders));
            }
            let (container, label) = container.into_live(db);
            entity.insert((container, evidence));
            if let Some(label) = label {
                entity.insert(label);
            }
        }
        ItemSave::SocialParcel { public, payload } => {
            entity.insert((public, payload));
        }
        ItemSave::Produce(id, quality) => {
            entity.insert(Produce(id, quality));
        }
        ItemSave::Deterrent { charges } => {
            entity.insert(Deterrent { charges });
        }
        ItemSave::Overclock { charges } => {
            entity.insert(Overclock { charges });
        }
        // Retired: `remove_retired_items` drops it before anything spawns.
        ItemSave::BenchModule(_) | ItemSave::Carton(_) => {}
        ItemSave::MeleeWeapon(kind) => {
            entity.insert(crate::combat::MeleeWeapon(kind));
        }
        ItemSave::AssayCartridge { campaign } => {
            entity.insert(crate::spy::AssayCartridge { campaign });
        }
        ItemSave::ContainmentCase { campaign } => {
            entity.insert(crate::changeling::ContainmentCase { campaign });
        }
    }
    entity.id()
}

type PlayerQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static PlayerAccount,
        Option<&'static Chemist>,
        &'static Transform,
        &'static Look,
        Option<&'static ActiveHand>,
    ),
>;

type ItemQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        Option<&'static Container>,
        Option<&'static Produce>,
        Option<&'static Deterrent>,
        Option<&'static Overclock>,
        Option<&'static Label>,
        Option<&'static SocialParcel>,
        Option<&'static ParcelPayload>,
        Option<&'static EvidenceItem>,
        Option<&'static InventorySlot>,
        Option<&'static HeldBy>,
        Option<&'static InSlot>,
        Option<&'static InSlotB>,
        Option<&'static Stored>,
    ),
    Or<(
        With<Container>,
        With<Produce>,
        With<Deterrent>,
        With<Overclock>,
        With<crate::combat::MeleeWeapon>,
        With<crate::spy::AssayCartridge>,
        With<crate::changeling::ContainmentCase>,
        With<SocialParcel>,
        With<EvidenceItem>,
        With<crate::analysis_reports::AnalysisReport>,
    )>,
>;

#[derive(SystemParam)]
struct SnapshotSource<'w, 's> {
    appearances: Option<Res<'w, crate::crew::appearance::AppearanceRoster>>,
    looks: Option<Res<'w, crate::player::PlayerLooks>>,
    players: PlayerQuery<'w, 's>,
    items: ItemQuery<'w, 's>,
    slot_c: Query<'w, 's, &'static InSlotC>,
    donation_slots: Query<'w, 's, &'static crate::machines::DonationSlot>,
    bench_items: Query<'w, 's, &'static crate::bench::InBench>,
    tanks: Query<'w, 's, &'static crate::machines::tanks::StockTank>,
    manufacturing: Query<'w, 's, &'static crate::knowledge::mastery::ManufacturingBatch>,
    bench_agitations: Query<'w, 's, &'static crate::bench::BenchAgitation>,
    processes: Query<
        'w,
        's,
        (
            Option<&'static crate::bench::BenchState>,
            Option<&'static crate::machines::ContainerStock>,
        ),
    >,
    charges: Query<
        'w,
        's,
        (
            &'static crate::containers::ArmedCharge,
            Option<&'static SavedChargeOwner>,
        ),
    >,
    reports: Query<'w, 's, &'static crate::analysis_reports::AnalysisReport>,
    loaders: Query<
        'w,
        's,
        (
            Option<&'static crate::containers::LoadedBy>,
            Option<&'static SavedLoaders>,
        ),
    >,
    at_counter: Query<'w, 's, &'static crate::crew::AtCounter>,
    // Beside `items` rather than in it: that tuple is at Bevy's 15-element
    // limit.
    weapons: Query<'w, 's, &'static crate::combat::MeleeWeapon>,
    cartridges: Query<'w, 's, &'static crate::spy::AssayCartridge>,
    cases: Query<'w, 's, &'static crate::changeling::ContainmentCase>,
    samples: Query<'w, 's, &'static crate::analysis_reports::SampleId>,
    case_samples: Query<'w, 's, &'static crate::security_case::CaseSample>,
    custody: Query<'w, 's, &'static crate::security_case::CaseCustody>,
    clipped: Query<'w, 's, &'static crate::analysis_reports::ClippedReport>,
    findings: Query<'w, 's, &'static crate::analysis_reports::SampleFindings>,
    report_outputs: Query<'w, 's, &'static crate::analysis_reports::ReportOutput>,
    security: Option<Res<'w, crate::security_case::SecurityCaseState>>,
    machines: Query<
        'w,
        's,
        (
            &'static Machine,
            &'static Transform,
            Option<&'static crate::lab::MachineSpotId>,
        ),
    >,
    machine_contents: Query<
        'w,
        's,
        (
            Entity,
            &'static Machine,
            &'static Transform,
            Option<&'static crate::machines::Buffer>,
            Option<&'static crate::machines::DispenseAmount>,
            Option<&'static crate::machines::Thermostat>,
            Option<&'static crate::lab::MachineSpotId>,
        ),
    >,
    bodies: Query<
        'w,
        's,
        (
            &'static crate::body::Body,
            &'static crate::body::Bloodstream,
        ),
    >,
    crew: Query<
        'w,
        's,
        (
            Entity,
            &'static crate::crew::CrewMember,
            &'static Transform,
            Option<&'static crate::crew::CrewRoute>,
            Option<&'static crate::crew::CrewAppearance>,
        ),
    >,
    accepted: Query<
        'w,
        's,
        (
            &'static crate::crew::CrewMember,
            &'static crate::orders::Order,
            &'static crate::order_intake::RequestContext,
            &'static crate::order_intake::AcceptedOrder,
            Option<&'static crate::orders::RetainsDelivery>,
        ),
    >,
    fulfillments: Query<'w, 's, &'static crate::orders::CarryingFulfillment>,
}

fn item_save(
    container: Option<&Container>,
    produce: Option<&Produce>,
    deterrent: Option<&Deterrent>,
    overclock: Option<&Overclock>,
    label: Option<&Label>,
    parcel: Option<&SocialParcel>,
    payload: Option<&ParcelPayload>,
    evidence: Option<&EvidenceItem>,
    db: &ChemDb,
) -> Option<ItemSave> {
    if let (Some(parcel), Some(payload)) = (parcel, payload) {
        Some(ItemSave::SocialParcel {
            public: parcel.clone(),
            payload: payload.clone(),
        })
    } else if let (Some(container), Some(evidence)) = (container, evidence) {
        Some(ItemSave::EvidenceContainer {
            container: ContainerSave::from_live(container, label, db),
            evidence: evidence.clone(),
        })
    } else if let Some(container) = container {
        Some(ItemSave::Container(ContainerSave::from_live(
            container, label, db,
        )))
    } else if let Some(produce) = produce {
        Some(ItemSave::Produce(produce.0, produce.1))
    } else if let Some(deterrent) = deterrent {
        Some(ItemSave::Deterrent {
            charges: deterrent.charges,
        })
    } else {
        overclock.map(|overclock| ItemSave::Overclock {
            charges: overclock.charges,
        })
    }
}

fn capture_world(source: &SnapshotSource, db: &ChemDb, pending: &PendingWorldState) -> WorldSave {
    let mut live: Vec<(Entity, AccountId, PlayerSave)> = source
        .players
        .iter()
        .map(|(entity, account, chemist, transform, look, active_hand)| {
            let host = chemist.is_some_and(|chemist| chemist.client == ClientId::Server);
            (
                entity,
                account.0,
                PlayerSave {
                    account: Some(account.0),
                    host,
                    position: transform.translation.to_array(),
                    yaw: look.yaw,
                    active_hand: active_hand.copied().unwrap_or_default().0,
                    items: Vec::new(),
                    physical: source
                        .bodies
                        .get(entity)
                        .ok()
                        .map(|(body, blood)| PhysicalSave::capture(body, blood, db)),
                },
            )
        })
        .collect();
    live.sort_by_key(|(_, account, _)| *account);
    let owners: HashMap<Entity, usize> = live
        .iter()
        .enumerate()
        .map(|(index, (entity, _, _))| (*entity, index))
        .collect();
    let mut placed = Vec::new();

    for (
        _entity,
        transform,
        container,
        produce,
        deterrent,
        overclock,
        label,
        parcel,
        payload,
        evidence,
        inventory,
        held,
        in_slot,
        in_slot_b,
        stored,
    ) in &source.items
    {
        let Some(item) = source
            .reports
            .get(_entity)
            .ok()
            .cloned()
            .map(ItemSave::Report)
            .or_else(|| {
                source
                    .weapons
                    .get(_entity)
                    .ok()
                    .map(|weapon| ItemSave::MeleeWeapon(weapon.0))
            })
            .or_else(|| {
                source
                    .cartridges
                    .get(_entity)
                    .ok()
                    .map(|cartridge| ItemSave::AssayCartridge {
                        campaign: cartridge.campaign,
                    })
            })
            .or_else(|| {
                source
                    .cases
                    .get(_entity)
                    .ok()
                    .map(|case| ItemSave::ContainmentCase {
                        campaign: case.campaign,
                    })
            })
            .or_else(|| {
                item_save(
                    container, produce, deterrent, overclock, label, parcel, payload, evidence, db,
                )
            })
        else {
            continue;
        };
        let mut item = item;
        if let ItemSave::Container(saved)
        | ItemSave::EvidenceContainer {
            container: saved, ..
        } = &mut item
        {
            saved.manufacturing = source
                .manufacturing
                .get(_entity)
                .cloned()
                .unwrap_or_default();
            saved.agitation = source
                .bench_agitations
                .get(_entity)
                .map(|a| {
                    a.0.reactions()
                        .map(|id| db.reactions.get(id).key.clone())
                        .collect()
                })
                .unwrap_or_default();
        }
        if let (
            ItemSave::Container(saved)
            | ItemSave::EvidenceContainer {
                container: saved, ..
            },
            Ok((loaded, pending)),
        ) = (&mut item, source.loaders.get(_entity))
        {
            saved.loaded_by = loaded
                .iter()
                .flat_map(|loaded| &loaded.0)
                .filter_map(|player| source.players.get(*player).ok())
                .map(|(_, account, ..)| account.0)
                .chain(pending.iter().flat_map(|pending| pending.0.iter().copied()))
                .collect();
            saved.loaded_by.sort();
            saved.loaded_by.dedup();
        }
        let item = if let Ok((armed, pending_owner)) = source.charges.get(_entity) {
            ItemSave::ArmedCharge {
                item: Box::new(item),
                remaining: armed.remaining_secs,
                owner: pending_owner.map(|owner| owner.0).or_else(|| {
                    source
                        .players
                        .get(armed.owner)
                        .ok()
                        .map(|(_, account, ..)| account.0)
                }),
            }
        } else {
            item
        };
        let sample = source.samples.get(_entity).ok().map(|s| s.0);
        let case_sample = source.case_samples.get(_entity).ok().map(|s| s.0);
        let custody = source.custody.get(_entity).ok().map(|s| s.0);
        let clipped = source.clipped.get(_entity).ok().map(|c| c.0.clone());
        let findings = source.findings.get(_entity).ok().cloned();
        let item = if label.is_some()
            || sample.is_some()
            || case_sample.is_some()
            || custody.is_some()
            || clipped.is_some()
            || findings.is_some()
        {
            ItemSave::Annotated {
                item: Box::new(item),
                label: label.map(|l| l.0.clone()),
                sample,
                case_sample,
                custody,
                clipped,
                findings,
            }
        } else {
            item
        };
        let owner = inventory
            .and_then(|inventory| owners.get(&inventory.owner).copied())
            .or_else(|| held.and_then(|held| owners.get(&held.0).copied()));
        if let Some(owner) = owner {
            // An item with `HeldBy` but no `InventorySlot` is mid-flight
            // between two commands; treat it as being in the right hand
            // rather than dropping it from the save.
            let slot = inventory
                .map(|inventory| inventory.slot)
                .unwrap_or(CarrySlot::Hand(Hand::Right));
            let active = slot.is_hand();
            live[owner].2.items.push(InventoryItemSave {
                slot: 0,
                active,
                carry: Some(slot),
                item,
            });
            continue;
        }

        if let Some((holder, delivery, need)) = held.and_then(|held| {
            source
                .fulfillments
                .get(held.0)
                .ok()
                .and_then(|delivery| delivery.stock.map(|need| (held.0, delivery, need)))
        }) {
            if let Some((_, member, ..)) = source.crew.iter().find(|(entity, ..)| *entity == holder)
            {
                let supplier = delivery.supplier_account.or_else(|| {
                    delivery.supplier.and_then(|entity| {
                        source
                            .players
                            .iter()
                            .find(|(player, ..)| *player == entity)
                            .map(|(_, account, ..)| account.0)
                    })
                });
                placed.push(PlacedItemSave {
                    transform: TransformSave::from_transform(transform),
                    placement: PlacementSave::MedicalStock {
                        carrier: member.name.clone(),
                        need,
                        supplier,
                    },
                    item,
                });
                continue;
            }
        }

        let relation = in_slot
            .map(|slot| (slot.0, MachineSlot::Primary))
            .or_else(|| {
                in_slot_b.map(|slot| {
                    let kind = source
                        .machines
                        .get(slot.0)
                        .ok()
                        .map(|(machine, ..)| machine.kind);
                    let role = if kind == Some(MachineKind::Packager) {
                        MachineSlot::PackagerStaging
                    } else {
                        MachineSlot::Secondary
                    };
                    (slot.0, role)
                })
            })
            .or_else(|| {
                source
                    .slot_c
                    .get(_entity)
                    .ok()
                    .map(|slot| (slot.0, MachineSlot::Tertiary))
            })
            .or_else(|| {
                stored.map(|stored| {
                    let slot = source.donation_slots.get(_entity).map_or(
                        MachineSlot::Stored,
                        |slot| MachineSlot::Donation(slot.0),
                    );
                    (stored.0, slot)
                })
            })
            .or_else(|| {
                source
                    .bench_items
                    .get(_entity)
                    .ok()
                    .map(|s| {
                        let slot = if s.socket.is_feed() {
                            MachineSlot::FixedBenchFeed(s.socket)
                        } else {
                            MachineSlot::Bench(s.socket)
                        };
                        (s.bench, slot)
                    })
            })
            .or_else(|| {
                source
                    .tanks
                    .get(_entity)
                    .ok()
                    .map(|t| (t.rack, MachineSlot::Tank(t.bay)))
            });
        let mut placement = relation
            .and_then(|(target, slot)| source.machines.get(target).ok().map(|m| (m, slot)))
            .map_or(PlacementSave::World, |((machine, transform, id), slot)| {
                PlacementSave::Machine {
                    machine: MachineLocator {
                        kind: machine.kind,
                        position: transform.translation.to_array(),
                        id: id.map(|id| id.0.clone()),
                    },
                    slot,
                }
            });
        if let Ok(output) = source.report_outputs.get(_entity) {
            if let Ok((machine, transform, id)) = source.machines.get(output.0) {
                placement = PlacementSave::ReportOutput {
                    machine: MachineLocator {
                        kind: machine.kind,
                        position: transform.translation.to_array(),
                        id: id.map(|id| id.0.clone()),
                    },
                };
            }
        }
        placed.push(PlacedItemSave {
            transform: TransformSave::from_transform(transform),
            placement,
            item,
        });
    }

    let mut players: Vec<PlayerSave> = live.into_iter().map(|(_, _, saved)| saved).collect();
    for player in &mut players {
        player.items.sort_by_key(|item| item.slot);
    }
    players.extend(pending.players.iter().cloned());
    placed.extend(pending.placed.iter().cloned());

    let mut accepted: Vec<AcceptedOrderSave> = source
        .accepted
        .iter()
        // A remedy order (a fault, a bed, a patient, Security's kit or a
        // sample) is asked again by whatever raised it. Restored without its
        // remedy it would come back as a plain order for the reference
        // reagent, kept by nobody.
        .filter(|(_, order, context, _, retains)| {
            order.remedy.is_none()
                || crate::utility_ai::medical_stock::stock_need(order).is_some()
                || (context.source == crate::order_intake::RequestSource::Restock
                    && retains.is_some())
        })
        .map(
            |(member, order, context, sequence, retains)| AcceptedOrderSave {
                name: member.name.clone(),
                role: member.role.clone(),
                reagent: db.reagents.get(order.reagent).key.clone(),
                specific: order.specific,
                minimum_purity: order.minimum_purity,
                remedy: order.remedy,
                preferred_form: order.preferred_form,
                stock_request: retains
                    .filter(|_| context.source == crate::order_intake::RequestSource::Restock)
                    .map(|retains| retains.request.clone()),
                amount_raw: order.amount.raw(),
                plea: order.plea.clone(),
                patience: order.patience,
                waited: order.waited,
                context: *context,
                sequence: sequence.sequence,
            },
        )
        .collect();
    // Unrestored orders are still owed: a save quit before the lab finished
    // spawning must not silently drop the commitments it just loaded.
    accepted.extend(pending.accepted.iter().cloned());
    accepted.sort_by_key(|order| order.sequence);

    WorldSave {
        version: WORLD_FORMAT_VERSION,
        appearances: {
            let mut appearances = source
                .appearances
                .as_ref()
                .map_or_else(HashMap::new, |roster| roster.0.clone());
            for (_, member, _, _, appearance) in &source.crew {
                if let Some(appearance) = appearance {
                    appearances.insert(member.name.clone(), *appearance);
                }
            }
            appearances
        },
        looks: source
            .looks
            .as_ref()
            .map_or_else(BTreeMap::new, |looks| looks.0.clone()),
        players,
        placed,
        security: source.security.as_deref().cloned().unwrap_or_default(),
        accepted,
        crew: source
            .crew
            .iter()
            .map(|(entity, member, transform, route, appearance)| CrewSave {
                name: member.name.clone(),
                appearance: appearance.copied(),
                route: route.map(|r| r.save()),
                at_counter: source.at_counter.get(entity).ok().map(|counter| counter.0),
                transform: TransformSave::from_transform(transform),
                physical: source
                    .bodies
                    .get(entity)
                    .ok()
                    .map(|(body, blood)| PhysicalSave::capture(body, blood, db)),
            })
            .chain(pending.crew.iter().cloned())
            .collect(),
        machines: source
            .machine_contents
            .iter()
            .map(
                |(entity, machine, transform, buffer, dispense, thermostat, id)| {
                    MachineSave {
                        bench: source
                            .processes
                            .get(entity)
                            .ok()
                            .and_then(|(b, _)| b)
                            .cloned(),
                        packaging: source
                            .processes
                            .get(entity)
                            .ok()
                            .and_then(|(_, stock)| stock)
                            .cloned(),
                        manufacturing: source
                            .manufacturing
                            .get(entity)
                            .cloned()
                            .unwrap_or_default(),
                        locator: MachineLocator {
                            kind: machine.kind,
                            position: transform.translation.to_array(),
                            id: id.map(|id| id.0.clone()),
                        },
                        buffer: buffer.filter(|_| machine.kind != MachineKind::Analyzer)
                            .map(|b| b.0.clone()),
                        reagent_keys: db.reagents.iter().map(|r| r.key.clone()).collect(),
                        dispense: dispense.map(|d| d.0),
                        disabled_for: machine.disabled_for,
                        thermostat: thermostat.copied(),
                    }
                },
            )
            .chain(pending.machines.iter().cloned())
            .collect(),
    }
}

fn autosave_world(
    time: Res<Time>,
    mut clock: ResMut<WorldAutosaveClock>,
    slot: Option<Res<SaveSlot>>,
    pending: Res<PendingWorldState>,
    cached: Res<CachedWorldState>,
    mut written: ResMut<WrittenWorldState>,
) {
    clock.0.tick(time.delta());
    if !clock.0.just_finished() {
        return;
    }
    write_cached_world(slot.as_deref(), &pending, &cached, &mut written);
}

fn flush_world(
    slot: Option<Res<SaveSlot>>,
    pending: Res<PendingWorldState>,
    cached: Res<CachedWorldState>,
    mut written: ResMut<WrittenWorldState>,
) {
    write_cached_world(slot.as_deref(), &pending, &cached, &mut written);
}

fn capture_world_cache(
    db: Res<ChemDb>,
    pending: Res<PendingWorldState>,
    source: SnapshotSource,
    mut cached: ResMut<CachedWorldState>,
) {
    cached.0 = Some(capture_world(&source, &db, &pending));
}

fn write_cached_world(
    slot: Option<&SaveSlot>,
    pending: &PendingWorldState,
    cached: &CachedWorldState,
    written: &mut WrittenWorldState,
) {
    let Some(slot) = slot else {
        return;
    };
    if pending.write_blocked {
        return;
    }
    let Some(save) = &cached.0 else {
        return;
    };
    if written.0.as_ref() == Some(save) {
        return;
    }
    match ron::ser::to_string_pretty(&save, ron::ser::PrettyConfig::default()) {
        Ok(text) => match slot.write_world(&text) {
            Ok(()) => written.0 = Some(save.clone()),
            Err(error) => warn!("could not write live lab state: {error}"),
        },
        Err(error) => warn!("could not serialize live lab state: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use chem_sim::ChemData;

    fn db() -> ChemDb {
        let reagents: crate::chem_data::ReagentList =
            ron::from_str(include_str!("../assets/data/chem.reagents.ron")).unwrap();
        let reactions: crate::chem_data::ReactionList =
            ron::from_str(include_str!("../assets/data/chem.reactions.ron")).unwrap();
        ChemDb(ChemData::from_defs(reagents.0, reactions.0).unwrap())
    }

    fn utility_station() -> App {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        app.add_plugins((
            MinimalPlugins.build().disable::<bevy::time::TimePlugin>(),
            bevy::state::app::StatesPlugin,
            RepliconSharedPlugin::default(),
        ))
        .init_resource::<Time>()
        .init_state::<AppState>()
        .add_plugins(crate::utility_ai::UtilityAiPlugin)
        .init_resource::<crate::crew::CrewPosts>()
        .init_resource::<crate::instability::StationStability>()
        .init_resource::<crate::orders::Shift>()
        .init_resource::<crate::antagonist::UnderworldStanding>()
        .init_resource::<crate::radio::RadioLog>()
        .add_message::<crate::crew::ErrandResolved>()
        .add_message::<crate::instability::StabilityEvent>()
        .add_message::<crate::orders::FulfillmentApplied>()
        .insert_resource(db())
        .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
        .insert_resource(areas)
        .add_systems(
            Update,
            crate::crew::run_errands.in_set(crate::utility_ai::UtilityAiSet::Navigate),
        );
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Playing);
        app.update();
        for (index, id) in [
            "cargo.manifest",
            "cargo.weigh",
            "cargo.sort",
            "cargo.dispatch",
            "cargo.requisition",
        ]
        .into_iter()
        .enumerate()
        {
            app.world_mut()
                .resource_mut::<crate::utility_ai::UtilitySpots>()
                .insert(id, Vec3::new(-4.0 + index as f32 * 2.0, 0.0, 0.0), 1);
        }
        app
    }

    #[test]
    fn reloaded_station_residents_resume_utility_work_without_saved_routes() {
        let mut roster: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../assets/data/station.crew.ron")).unwrap();
        roster.extend(
            crate::crew::fluff::support_crew()
                .iter()
                .map(|(name, role)| crate::crew::CrewDef {
                    name: (*name).into(),
                    role: (*role).into(),
                }),
        );
        // Matches the reported save: 25 residents had no route because utility
        // work owns an Errand or is stationary; only these six retained one.
        let routed = [
            "Steward Amari",
            "Dr. Vance",
            "Orderly Imani",
            "Paramedic Hale",
            "Chief Engineer Morrow",
            "Nurse Okonkwo",
        ];
        let mut source = World::new();
        source.insert_resource(db());
        source.init_resource::<PendingWorldState>();
        source.init_resource::<CachedWorldState>();
        let start = Vec3::new(0.0, crate::crew::BODY_OFFSET, -2.0);
        for member in &roster {
            let mut actor = source.spawn((
                crate::crew::CrewMember {
                    name: member.name.clone(),
                    role: member.role.clone(),
                },
                Transform::from_translation(start),
                crate::body::Body::default(),
                crate::body::Bloodstream::default(),
            ));
            if routed.contains(&member.name.as_str()) {
                actor.insert(crate::crew::CrewRoute::standing());
            }
        }
        source.run_system_once(capture_world_cache).unwrap();
        let mut saved = source.resource::<CachedWorldState>().0.clone().unwrap();
        assert_eq!(saved.crew.len(), 31);
        assert_eq!(
            saved
                .crew
                .iter()
                .filter(|crew| crew.route.is_none())
                .count(),
            25
        );

        // A second round trip must also reconstruct controllers from physical
        // facts, rather than depending on frame-level actions being serialized.
        for reload in 1..=2 {
            let decoded: WorldSave = ron::from_str(&ron::ser::to_string(&saved).unwrap()).unwrap();
            let mut app = utility_station();
            app.insert_resource(PendingWorldState {
                crew: decoded.crew,
                ..default()
            });
            app.init_resource::<CachedWorldState>();
            let actors: Vec<_> = roster
                .iter()
                .map(|member| {
                    app.world_mut()
                        .spawn((
                            crate::crew::CrewMember {
                                name: member.name.clone(),
                                role: member.role.clone(),
                            },
                            Transform::default(),
                            crate::crew::StationResident,
                            crate::crew::Ambient::new(0.0),
                            crate::crew::CrewRoute::standing(),
                            crate::crew::NeedsDepartmentPlacement,
                        ))
                        .id()
                })
                .collect();
            // Map population and physical restoration run in Update; utility
            // activation first sees their restored bodies in the next PreUpdate.
            app.world_mut()
                .run_system_once(restore_physical_world)
                .unwrap();
            app.update();
            let skipped: Vec<_> = actors
                .iter()
                .filter(|actor| {
                    app.world()
                        .get::<crate::utility_ai::UtilityAgent>(**actor)
                        .is_none()
                })
                .map(|actor| {
                    app.world()
                        .get::<crate::crew::CrewMember>(*actor)
                        .unwrap()
                        .name
                        .clone()
                })
                .collect();
            assert!(
                skipped.is_empty(),
                "reload {reload} skipped AI activation for {skipped:?}"
            );
            let cargo: Vec<_> = actors
                .iter()
                .filter(|actor| {
                    app.world()
                        .get::<crate::crew::CrewMember>(**actor)
                        .unwrap()
                        .role
                        == "Cargo"
                })
                .map(|actor| {
                    (
                        *actor,
                        app.world().get::<Transform>(*actor).unwrap().translation,
                    )
                })
                .collect();
            let mut moved = false;
            for _ in 0..500 {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_secs_f32(0.1));
                app.update();
                moved |= cargo.iter().any(|(actor, position)| {
                    app.world()
                        .get::<Transform>(*actor)
                        .unwrap()
                        .translation
                        .distance(*position)
                        > 0.5
                });
                if moved
                    && app
                        .world()
                        .resource::<crate::utility_ai::CargoWorkState>()
                        .processed
                        > 0
                {
                    break;
                }
            }
            assert!(moved, "reload {reload}: restored Cargo crew never walked");
            assert!(
                app.world()
                    .resource::<crate::utility_ai::CargoWorkState>()
                    .processed
                    > 0,
                "reload {reload}: restored crew never completed real freight work"
            );
            app.world_mut()
                .run_system_once(capture_world_cache)
                .unwrap();
            saved = app
                .world()
                .resource::<CachedWorldState>()
                .0
                .clone()
                .unwrap();
        }
    }

    #[test]
    fn physical_world_round_trip_keeps_injuries_doses_positions_and_machine_contents() {
        let db = db();
        let mut world = World::new();
        world.insert_resource(self::db());
        world.init_resource::<PendingWorldState>();
        world.init_resource::<CachedWorldState>();
        let mut body = crate::body::Body::default();
        body.0.damage.brute = Units::whole(42);
        let mut blood = crate::body::Bloodstream::default();
        let _ = blood.0.blood.add(db.reagent("water"), Units::whole(7));
        let _ = blood.0.stomach.add(db.reagent("water"), Units::whole(3));
        blood.0.add_status(chem_sim::StatusKind::Sedated, 18.0, 1.5);
        let account = AccountId::from_bytes([3; 16]);
        let appearance = crate::crew::CrewAppearance {
            species: crate::crew::appearance::CrewSpecies::HumanFeminine,
            hair_style: 3,
            hair_color: 2,
            skin_tone: 1,
            mutation_seed: 12345,
            ..default()
        };
        world.spawn((
            PlayerAccount(account),
            Chemist {
                client: ClientId::Server,
            },
            Transform::from_xyz(2.0, 1.7, 3.0),
            Look::default(),
            body,
            blood.clone(),
        ));
        world.spawn((
            crate::crew::CrewMember {
                name: "Saved crew".into(),
                role: "Medical".into(),
            },
            appearance,
            Transform::from_xyz(10.0, 0.93, 12.0),
            body,
            blood.clone(),
            crate::crew::CrewRoute::to(Vec3::new(13.0, 0.93, 14.0)),
        ));
        let mut solution = Solution::unbounded();
        let _ = solution.add_profiled(db.reagent("water"), Units::whole(11), 0.75, 5.5);
        solution.temperature = Kelvin(401.0);
        let thermostat = crate::machines::Thermostat {
            target: Kelvin(430.0),
            powered: true,
        };
        world.spawn((
            Machine::new(MachineKind::Packager),
            Transform::from_xyz(4.0, 0.0, 5.0),
            crate::machines::Buffer(solution.clone()),
            crate::machines::ContainerStock(vec![(ContainerKind::Bottle, 3)]),
            thermostat,
            crate::machines::DispenseAmount(Units::whole(25)),
        ));
        world.run_system_once(capture_world_cache).unwrap();
        let save = world.resource::<CachedWorldState>().0.as_ref().unwrap();
        let decoded: WorldSave =
            ron::from_str(&ron::ser::to_string_pretty(save, default()).unwrap()).unwrap();
        assert_eq!(decoded.appearances.get("Saved crew"), Some(&appearance));
        let mut restored = World::new();
        restored.insert_resource(db);
        restored.insert_resource(PendingWorldState {
            players: decoded.players.into(),
            crew: decoded.crew,
            machines: decoded.machines,
            ..default()
        });
        let player = restored
            .spawn((
                PlayerAccount(account),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::default(),
                Look::default(),
            ))
            .id();
        restored.run_system_once(restore_lobby_players).unwrap();
        assert_eq!(restored.get::<crate::body::Body>(player), Some(&body));
        assert_eq!(
            restored.get::<crate::body::Bloodstream>(player),
            Some(&blood)
        );
        // Deferred map/crew entries survive until their target exists.
        restored.run_system_once(restore_physical_world).unwrap();
        assert_eq!(restored.resource::<PendingWorldState>().machines.len(), 1);
        assert_eq!(restored.resource::<PendingWorldState>().crew.len(), 1);
        let crew = restored
            .spawn((
                crate::crew::CrewMember {
                    name: "Saved crew".into(),
                    role: "Medical".into(),
                },
                Transform::default(),
                crate::crew::NeedsDepartmentPlacement,
            ))
            .id();
        let machine = restored
            .spawn((
                Machine::new(MachineKind::Packager),
                Transform::from_xyz(4.0, 0.0, 5.0),
            ))
            .id();
        restored.run_system_once(restore_physical_world).unwrap();
        assert_eq!(
            restored.get::<Transform>(crew).unwrap().translation,
            Vec3::new(10.0, 0.93, 12.0)
        );
        assert!(restored
            .get::<crate::crew::NeedsDepartmentPlacement>(crew)
            .is_none());
        assert_eq!(restored.get::<crate::body::Bloodstream>(crew), Some(&blood));
        assert_eq!(
            restored.get::<crate::crew::CrewAppearance>(crew),
            Some(&appearance)
        );
        assert_eq!(
            restored.get::<crate::machines::Buffer>(machine).unwrap().0,
            solution
        );
        assert_eq!(
            restored.get::<crate::machines::ContainerStock>(machine),
            Some(&crate::machines::ContainerStock(vec![(
                ContainerKind::Bottle,
                3
            )]))
        );
        assert_eq!(
            restored.get::<crate::machines::Thermostat>(machine),
            Some(&thermostat)
        );
        assert_eq!(
            restored
                .get::<crate::machines::DispenseAmount>(machine)
                .unwrap()
                .0,
            Units::whole(25)
        );
    }

    #[test]
    fn legacy_analyzer_discards_saved_rejects_and_restores_its_loaded_sample() {
        let db = db();
        let water = db.reagent("water");
        let locator = MachineLocator {
            kind: MachineKind::Analyzer,
            position: [0.0; 3],
            id: None,
        };
        let mut waste = Solution::unbounded();
        let _ = waste.add(water, Units::whole(12));
        let mut vessel = Container::new(ContainerKind::Beaker);
        let _ = vessel.solution.add_profiled(water, Units::whole(7), 0.85, 7.0);
        let saved = WorldSave {
            machines: vec![MachineSave {
                locator: locator.clone(),
                buffer: Some(waste),
                reagent_keys: db.reagents.iter().map(|r| r.key.clone()).collect(),
                bench: None,
                packaging: None,
                manufacturing: default(),
                dispense: None,
                disabled_for: 0.0,
                thermostat: None,
            }],
            placed: vec![PlacedItemSave {
                transform: TransformSave::from_transform(&Transform::default()),
                placement: PlacementSave::Machine { machine: locator, slot: MachineSlot::Primary },
                item: ItemSave::Annotated {
                    item: Box::new(ItemSave::Container(ContainerSave::from_live(&vessel, None, &db))),
                    label: None,
                    sample: Some(17),
                    case_sample: Some(42),
                    custody: None,
                    clipped: None,
                    findings: None,
                },
            }],
            ..default()
        };
        let decoded: WorldSave = ron::from_str(&ron::ser::to_string(&saved).unwrap()).unwrap();
        let mut world = World::new();
        world.insert_resource(db);
        world.insert_resource(PendingWorldState { machines: decoded.machines, placed: decoded.placed, ..default() });
        let analyzer = world.spawn((Machine::new(MachineKind::Analyzer), Transform::default())).id();
        world.run_system_once(restore_physical_world).unwrap();
        world.run_system_once(restore_placed_items).unwrap();
        assert!(world.get::<crate::machines::Buffer>(analyzer).is_none());
        let (slot, sample, container, case) = world.query::<(
            &InSlot, &crate::analysis_reports::SampleId, &Container, &crate::security_case::CaseSample,
        )>().single(&world).unwrap();
        assert_eq!((slot.0, sample.0, case.0), (analyzer, 17, 42));
        assert_eq!(container.solution, vessel.solution);
    }

    /// Falsified by a witness's sample that reloads as plain chemistry, or
    /// falls out of the mailbox it was posted in.
    #[test]
    fn a_found_sample_keeps_its_findings_in_the_mailbox_across_a_reload() {
        let findings = crate::analysis_reports::SampleFindings {
            antag: crate::arc::AntagId::Blob,
            text: "Still warm.".into(),
        };
        let mailbox = |world: &mut World| {
            world
                .spawn((
                    Machine::new(MachineKind::Mailbox),
                    Transform::from_xyz(3.0, 1.0, 4.0),
                    crate::lab::MachineSpotId("mailbox.lab".into()),
                ))
                .id()
        };
        let mut source = World::new();
        source.insert_resource(db());
        source.init_resource::<PendingWorldState>();
        source.init_resource::<CachedWorldState>();
        let posted_to = mailbox(&mut source);
        let mut sample = Container::new(ContainerKind::Bottle);
        let _ = sample.solution.add(
            source.resource::<ChemDb>().reagent("slime_jelly"),
            Units::whole(6),
        );
        source.spawn((
            sample,
            Label("Found in Medical".into()),
            findings.clone(),
            Stored(posted_to),
            Transform::default(),
        ));
        source.run_system_once(capture_world_cache).unwrap();
        let save = source.resource::<CachedWorldState>().0.clone().unwrap();
        let decoded: WorldSave = ron::from_str(&ron::ser::to_string(&save).unwrap()).unwrap();

        let mut restored = World::new();
        restored.insert_resource(db());
        restored.insert_resource(PendingWorldState {
            placed: decoded.placed,
            machines: decoded.machines,
            ..default()
        });
        let reloaded_box = mailbox(&mut restored);
        restored.run_system_once(restore_physical_world).unwrap();
        restored.run_system_once(restore_placed_items).unwrap();
        let (kept, stored) = restored
            .query::<(&crate::analysis_reports::SampleFindings, &Stored)>()
            .single(&restored)
            .unwrap();
        assert_eq!(kept, &findings);
        assert_eq!(stored.0, reloaded_box);
    }

    #[test]
    fn relocated_medical_storage_keeps_bottles_and_machine_state_in_legacy_and_named_saves() {
        for legacy in [false, true] {
            let mut source = World::new();
            source.insert_resource(db());
            source.init_resource::<PendingWorldState>();
            source.init_resource::<CachedWorldState>();
            let mut machine = Machine::new(MachineKind::Locker);
            machine.disabled_for = 7.0;
            let old = Transform::from_xyz(-11.75, 0.85, -0.95);
            let locker = source
                .spawn((
                    machine,
                    old,
                    crate::lab::MachineSpotId("locker.shared".into()),
                ))
                .id();
            let mut medicine = Container::new(ContainerKind::Bottle);
            let _ = medicine.solution.add(
                source.resource::<ChemDb>().reagent("kelotane"),
                Units::whole(23),
            );
            source.spawn((
                medicine,
                Label("Ward burn medicine".into()),
                Stored(locker),
                Transform::default(),
            ));
            source.run_system_once(capture_world_cache).unwrap();
            let mut save = source
                .resource::<CachedWorldState>()
                .0
                .as_ref()
                .unwrap()
                .clone();
            if legacy {
                for machine in &mut save.machines {
                    machine.locator.id = None;
                }
                for item in &mut save.placed {
                    if let PlacementSave::Machine { machine, .. } = &mut item.placement {
                        machine.id = None;
                    }
                }
            }
            let decoded: WorldSave = ron::from_str(&ron::ser::to_string(&save).unwrap()).unwrap();
            let mut restored = World::new();
            restored.insert_resource(db());
            restored.insert_resource(PendingWorldState {
                placed: decoded.placed,
                machines: decoded.machines,
                ..default()
            });
            let moved = restored
                .spawn((
                    Machine::new(MachineKind::Locker),
                    Transform::from_xyz(-20.5, 0.85, -2.525),
                    crate::lab::MachineSpotId("locker.shared".into()),
                ))
                .id();
            let unrelated = restored
                .spawn((
                    Machine::new(MachineKind::Locker),
                    old,
                    crate::lab::MachineSpotId("locker.unrelated".into()),
                ))
                .id();
            restored.run_system_once(restore_physical_world).unwrap();
            restored.run_system_once(restore_placed_items).unwrap();
            assert!(restored.resource::<PendingWorldState>().placed.is_empty());
            assert!(restored.resource::<PendingWorldState>().machines.is_empty());
            let (container, label, stored) = restored
                .query::<(&Container, &Label, &Stored)>()
                .single(&restored)
                .unwrap();
            assert_eq!(
                stored.0, moved,
                "contents must follow the cabinet rather than its former position"
            );
            assert_eq!(label.0, "Ward burn medicine");
            assert_eq!(
                container
                    .solution
                    .volume_of(restored.resource::<ChemDb>().reagent("kelotane")),
                Units::whole(23)
            );
            assert_eq!(restored.get::<Machine>(moved).unwrap().disabled_for, 7.0);
            assert_eq!(
                restored.get::<Machine>(unrelated).unwrap().disabled_for,
                0.0
            );
        }
    }

    /// Older world snapshots name Medical's box `MedicalSupplyIntake`. One with
    /// a bottle still in it must load, whether it saved the box's map id or
    /// only where it stood, and put the bottle back in Medical's box.
    #[test]
    fn a_snapshot_naming_the_old_medical_intake_restores_its_bottle() {
        for named in [true, false] {
            let mut source = World::new();
            source.insert_resource(db());
            source.init_resource::<PendingWorldState>();
            source.init_resource::<CachedWorldState>();
            let intake = source
                .spawn((
                    Machine::new(MachineKind::SupplyIntake),
                    Transform::from_xyz(-20.5, 0.85, -1.5),
                    crate::lab::MachineSpotId("medical.supply_intake".into()),
                ))
                .id();
            let mut medicine = Container::new(ContainerKind::Bottle);
            let _ = medicine.solution.add(
                source.resource::<ChemDb>().reagent("kelotane"),
                Units::whole(12),
            );
            source.spawn((
                medicine,
                Label("Kelotane".into()),
                Stored(intake),
                Transform::default(),
            ));
            source.run_system_once(capture_world_cache).unwrap();
            let mut save = source
                .resource::<CachedWorldState>()
                .0
                .as_ref()
                .unwrap()
                .clone();
            if !named {
                for machine in &mut save.machines {
                    machine.locator.id = None;
                }
                for item in &mut save.placed {
                    if let PlacementSave::Machine { machine, .. } = &mut item.placement {
                        machine.id = None;
                    }
                }
            }
            let text = ron::ser::to_string(&save)
                .unwrap()
                .replace("SupplyIntake", "MedicalSupplyIntake");
            assert!(text.contains("MedicalSupplyIntake"));
            let decoded: WorldSave = ron::from_str(&text).expect("an old snapshot still loads");

            let mut restored = World::new();
            restored.insert_resource(db());
            restored.insert_resource(PendingWorldState {
                placed: decoded.placed,
                machines: decoded.machines,
                ..default()
            });
            let today = restored
                .spawn((
                    Machine::new(MachineKind::SupplyIntake),
                    crate::machines::IntakeDepartment(crate::orders::Department::Medical),
                    Transform::from_xyz(-11.75, 1.37, -1.15),
                    crate::lab::MachineSpotId("medical.supply_intake".into()),
                ))
                .id();
            restored.run_system_once(restore_physical_world).unwrap();
            restored.run_system_once(restore_placed_items).unwrap();
            let (label, stored) = restored
                .query::<(&Label, &Stored)>()
                .single(&restored)
                .unwrap();
            assert_eq!(stored.0, today, "named: {named}");
            assert_eq!(label.0, "Kelotane");
        }
    }

    #[test]
    fn a_staged_donation_keeps_its_sample_and_tray_position_across_save() {
        use crate::analysis_reports::SampleId;
        use crate::machines::DonationSlot;

        let mut source = World::new();
        source.insert_resource(db());
        source.init_resource::<PendingWorldState>();
        source.init_resource::<CachedWorldState>();
        let machine = || (Machine::new(MachineKind::SupplyIntake), Transform::default());
        let intake = source.spawn(machine()).id();
        let mut bottle = Container::new(ContainerKind::Bottle);
        let _ = bottle.solution.add(source.resource::<ChemDb>().reagent("kelotane"), Units::whole(7));
        source.spawn((
            bottle,
            Label("Kelotane".into()),
            Stored(intake),
            DonationSlot(3),
            SampleId(79),
            Transform::default(),
        ));
        source.run_system_once(capture_world_cache).unwrap();
        let save = source.resource::<CachedWorldState>().0.as_ref().unwrap();
        let decoded: WorldSave = ron::from_str(&ron::to_string(save).unwrap()).unwrap();

        let mut restored = World::new();
        restored.insert_resource(db());
        restored.insert_resource(PendingWorldState {
            placed: decoded.placed,
            ..default()
        });
        let intake = restored.spawn(machine()).id();
        restored.run_system_once(restore_placed_items).unwrap();
        let (stored, slot, sample, bottle) = restored
            .query::<(&Stored, &DonationSlot, &SampleId, &Container)>()
            .single(&restored)
            .unwrap();
        assert_eq!((stored.0, slot.0, sample.0), (intake, 3, 79));
        assert_eq!(bottle.solution.total_volume(), Units::whole(7));
    }

    #[test]
    fn body_reagent_keys_survive_a_reordered_registry() {
        let old = db();
        let mut blood = crate::body::Bloodstream::default();
        let _ = blood
            .0
            .blood
            .add_profiled(old.reagent("water"), Units::whole(7), 0.8, 6.2);
        blood.0.add_status(chem_sim::StatusKind::Sedated, 12.0, 2.0);
        let saved = PhysicalSave::capture(&crate::body::Body::default(), &blood, &old);
        let mut reagents: crate::chem_data::ReagentList =
            ron::from_str(include_str!("../assets/data/chem.reagents.ron")).unwrap();
        reagents.0.reverse();
        let reactions: crate::chem_data::ReactionList =
            ron::from_str(include_str!("../assets/data/chem.reactions.ron")).unwrap();
        let new = ChemDb(ChemData::from_defs(reagents.0, reactions.0).unwrap());
        assert_ne!(old.reagent("water"), new.reagent("water"));
        let (_, restored) = saved.restore(&new);
        assert_eq!(
            restored.0.blood.volume_of(new.reagent("water")),
            Units::whole(7)
        );
        assert_eq!(restored.0.blood.purity_of(new.reagent("water")), 0.8);
        assert_eq!(
            restored.0.status(chem_sim::StatusKind::Sedated),
            blood.0.status(chem_sim::StatusKind::Sedated)
        );
    }

    #[test]
    fn a_plant_saved_before_crop_quality_loads_at_good() {
        #[derive(serde::Serialize)]
        enum Old {
            Produce(ProduceId),
        }
        let text = ron::to_string(&Old::Produce(ProduceId(3))).unwrap();
        let loaded: ItemSave = ron::from_str(&text).expect("an old plant still loads");
        assert!(matches!(
            loaded,
            ItemSave::Produce(ProduceId(3), CropQuality::Good)
        ));
        let prime = ItemSave::Produce(ProduceId(3), CropQuality::Prime);
        let decoded: ItemSave = ron::from_str(&ron::to_string(&prime).unwrap()).unwrap();
        assert!(matches!(
            decoded,
            ItemSave::Produce(ProduceId(3), CropQuality::Prime)
        ));
    }

    #[test]
    fn a_loaded_charge_keeps_its_fuse_and_rebinds_its_owner() {
        let account = AccountId::from_bytes([9; 16]);
        let item = ItemSave::ArmedCharge {
            item: Box::new(ItemSave::Container(ContainerSave::from_live(
                &Container::new(ContainerKind::ChemicalCharge5),
                None,
                &db(),
            ))),
            remaining: 3.25,
            owner: Some(account),
        };
        let decoded: ItemSave = ron::from_str(&ron::to_string(&item).unwrap()).unwrap();
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState {
            placed: vec![PlacedItemSave {
                transform: TransformSave::from_transform(&Transform::default()),
                placement: PlacementSave::World,
                item: decoded,
            }],
            ..default()
        });
        world.run_system_once(restore_placed_items).unwrap();
        let player = world.spawn(PlayerAccount(account)).id();
        world.run_system_once(restore_physical_world).unwrap();
        let armed = world
            .query::<&crate::containers::ArmedCharge>()
            .single(&world)
            .unwrap();
        assert_eq!(armed.remaining_secs, 3.25);
        assert_eq!(armed.owner, player);
    }

    #[test]
    fn legacy_paper_is_removed_without_losing_other_saved_items() {
        let item = |kind| {
            ItemSave::Container(ContainerSave::from_live(&Container::new(kind), None, &db()))
        };
        let mut save = WorldSave {
            placed: [
                ContainerKind::PhPaper,
                ContainerKind::PhPaperAcid,
                ContainerKind::Beaker,
            ]
            .into_iter()
            .map(|kind| PlacedItemSave {
                transform: TransformSave::from_transform(&Transform::default()),
                placement: PlacementSave::World,
                item: item(kind),
            })
            .collect(),
            players: vec![PlayerSave {
                account: None,
                host: true,
                position: [0.0; 3],
                yaw: 0.0,
                active_hand: Hand::Right,
                physical: None,
                items: [ContainerKind::PhPaperNeutral, ContainerKind::Syringe]
                    .into_iter()
                    .map(|kind| InventoryItemSave {
                        slot: 0,
                        active: true,
                        carry: Some(CarrySlot::Hand(Hand::Right)),
                        item: ItemSave::Annotated {
                            item: Box::new(item(kind)),
                            label: Some("kept label".into()),
                            sample: None,
                            case_sample: None,
                            custody: None,
                            clipped: None,
                            findings: None,
                        },
                    })
                    .collect(),
            }],
            ..default()
        };
        let encoded = ron::to_string(&save).unwrap();
        save = ron::from_str(&encoded).unwrap();
        save.remove_retired_items();
        assert_eq!(save.placed.len(), 1);
        assert_eq!(save.players[0].items.len(), 1);
        assert!(
            matches!(save.placed[0].item, ItemSave::Container(ref container) if container.kind == ContainerKind::Beaker)
        );
        assert!(
            matches!(save.players[0].items[0].item, ItemSave::Annotated { ref label, .. } if label.as_deref() == Some("kept label"))
        );
    }

    #[test]
    fn a_beaker_left_in_a_retired_mixer_is_set_down_in_front_of_it() {
        let placed = |id: &str| PlacedItemSave {
            transform: TransformSave::from_transform(&Transform::from_xyz(-2.2, 1.9, -5.0)),
            placement: PlacementSave::Machine {
                machine: MachineLocator {
                    kind: MachineKind::Packager,
                    position: [-2.2, 0.85, -5.05],
                    id: Some(id.into()),
                },
                slot: MachineSlot::Primary,
            },
            item: ItemSave::Container(ContainerSave::from_live(
                &Container::new(ContainerKind::Beaker),
                None,
                &db(),
            )),
        };
        let mut save = WorldSave {
            placed: vec![placed("mixer.a"), placed("packager.main")],
            ..default()
        };
        save.release_retired_machine_slots();
        assert_eq!(save.placed[0].placement, PlacementSave::World);
        let at = save.placed[0].transform.into_transform().translation;
        let lift = ContainerKind::Beaker.dimensions().1 * 0.5;
        assert!(at.distance(Vec3::new(-2.2, lift, -4.05)) < 0.001);
        assert!(matches!(
            save.placed[1].placement,
            PlacementSave::Machine { .. }
        ));
    }

    #[test]
    fn solution_round_trip_uses_reagent_keys_and_preserves_quality() {
        let db = db();
        let water = db.reagents.id_of("water").unwrap();
        let mut container = Container::new(ContainerKind::Beaker);
        container.solution.temperature = Kelvin(412.5);
        let _ = container
            .solution
            .add_profiled(water, Units::from_f64(17.25), 0.73, 5.4);
        let saved = ContainerSave::from_live(&container, Some(&Label("sample".into())), &db);
        assert_eq!(saved.solution.reagents[0].key, "water");

        let (restored, label) = saved.into_live(&db);
        assert_eq!(restored.solution.volume_of(water), Units::from_f64(17.25));
        assert_eq!(restored.solution.purity_of(water), 0.73);
        assert_eq!(restored.solution.reagent_ph(water), 5.4);
        assert_eq!(restored.solution.temperature, Kelvin(412.5));
        assert_eq!(label.unwrap().0, "sample");
    }

    #[test]
    fn sparse_older_world_snapshot_remains_readable() {
        let save: WorldSave = ron::from_str("(players: [], placed: [])").unwrap();
        assert_eq!(save.version, 0);
        assert!(save.looks.is_empty());
    }

    #[test]
    fn every_saved_look_round_trips_and_is_readable_before_loading() {
        let look = |skin_tone| crate::crew::CrewAppearance {
            species: crate::crew::appearance::CrewSpecies::Cairn,
            skin_tone,
            ..default()
        };
        // More chemists than fit in a lab at once.
        let looks: BTreeMap<_, _> = (1..=6u8)
            .map(|i| (AccountId::from_bytes([i; 16]), look(i % 6)))
            .collect();
        let text = ron::to_string(&WorldSave {
            looks: looks.clone(),
            ..default()
        })
        .unwrap();
        assert_eq!(ron::from_str::<WorldSave>(&text).unwrap().looks, looks);
        // Plain RON is the legacy import path, so no integrity key is touched.
        let dir = std::env::temp_dir().join(format!("chemgame-looks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("world.ron");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(looks_at(&path), looks);
        assert!(looks_at(&dir.join("missing.ron")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parcels_and_evidence_keep_one_incident_identity_across_reload() {
        let parcel = ItemSave::SocialParcel {
            public: SocialParcel {
                recipient: crate::social::BEX.into(),
                priority: true,
                seal: crate::social::ParcelSeal::Sealed,
            },
            payload: ParcelPayload {
                incident_id: 77,
                sender: crate::social::SATO.into(),
                evidence_for: Some(crate::social::SATO.into()),
                reagent: Some("space_drugs".into()),
            },
        };
        let evidence = ItemSave::EvidenceContainer {
            container: ContainerSave::from_live(
                &Container::new(ContainerKind::Bottle),
                None,
                &db(),
            ),
            evidence: EvidenceItem {
                incident_id: 77,
                against: crate::social::SATO.into(),
                description: "manifest link".into(),
            },
        };
        let save = WorldSave {
            version: WORLD_FORMAT_VERSION,
            placed: vec![
                PlacedItemSave {
                    transform: TransformSave::from_transform(&Transform::default()),
                    placement: PlacementSave::World,
                    item: parcel,
                },
                PlacedItemSave {
                    transform: TransformSave::from_transform(&Transform::default()),
                    placement: PlacementSave::World,
                    item: evidence,
                },
            ],
            ..default()
        };

        let text = ron::ser::to_string(&save).unwrap();
        let restored: WorldSave = ron::from_str(&text).unwrap();
        assert_eq!(restored, save);
    }

    #[test]
    fn annotated_reports_and_custody_metadata_survive_save_and_restore() {
        let db = db();
        let mut container = Container::new(ContainerKind::Bottle);
        let _ = container
            .solution
            .add(db.reagent("water"), Units::whole(12));
        let mut report = crate::analysis_reports::AnalysisReport::measure(
            &container.solution,
            &db,
            17,
            30.0,
            Some(42),
        );
        report.revision = 3;
        let saved = WorldSave {
            version: WORLD_FORMAT_VERSION,
            security: crate::security_case::SecurityCaseState {
                complaints: 3,
                investigations: vec![crate::security_case::suspects::Investigation {
                    campaign: crate::arc::CampaignId(9), operative: "Hale".into(),
                    arrests: vec![crate::security_case::suspects::WrongHold {
                        resident: "Janitor Malik".into(), remaining: 119.0, release_reason: None,
                    }],
                }],
                traces: vec![
                    ron::from_str("(id:42,campaign:(9),sample:17,at:(0.0,0.0,0.0),collected:true,delivered:true,finding:None,retry_left:0.0,next_revision:3)").unwrap(),
                    ron::from_str("(id:43,campaign:(9),sample:18,at:(0.0,0.0,0.0),collected:false,delivered:false,finding:None,retry_left:4.0,next_revision:0,kind:Blood(resident:\"Yeoman Sissel\",known_intake:[\"Ethanol\"]))").unwrap(),
                    ron::from_str("(id:44,campaign:(9),sample:19,at:(0.0,0.0,0.0),collected:true,delivered:true,finding:Some((report:3,scanned_at:30.0,compound:Some(\"Space Lube\"),source:Some(\"operative kit stores\"),confidence:95.0,revision:3,reagent:Some(\"space_lube\"))),retry_left:0.0,next_revision:3,kind:Crate)").unwrap(),
                ],
                history: vec![crate::security_case::CaseRecord {
                    id: 41,
                    customer: "Customer".into(),
                    result: "Released".into(),
                }],
                ..default()
            },
            placed: vec![
                PlacedItemSave {
                    transform: TransformSave::from_transform(&Transform::default()),
                    placement: PlacementSave::ReportOutput {
                        machine: MachineLocator {
                            kind: MachineKind::Analyzer,
                            position: [0.0; 3],
                            id: None,
                        },
                    },
                    item: ItemSave::Annotated {
                        item: Box::new(ItemSave::Report(report.clone())),
                        label: Some("Nothing to see here".into()),
                        sample: None,
                        case_sample: None,
                        custody: None,
                        clipped: None,
                        findings: None,
                    },
                },
                PlacedItemSave {
                    transform: TransformSave::from_transform(&Transform::default()),
                    placement: PlacementSave::World,
                    item: ItemSave::Annotated {
                        item: Box::new(ItemSave::Container(ContainerSave::from_live(
                            &container, None, &db,
                        ))),
                        label: Some("Totally juice".into()),
                        sample: Some(17),
                        case_sample: Some(42),
                        custody: Some(42),
                        clipped: None,
                        findings: None,
                    },
                },
            ],
            ..default()
        };
        let encoded = ron::ser::to_string(&saved).unwrap();
        let decoded: WorldSave = ron::from_str(&encoded).unwrap();
        assert_eq!(decoded, saved);
        let mut world = World::new();
        world.insert_resource(db);
        world.insert_resource(decoded.security.clone());
        let analyzer = world
            .spawn((Machine::new(MachineKind::Analyzer), Transform::default()))
            .id();
        world.insert_resource(PendingWorldState {
            placed: decoded.placed,
            ..default()
        });
        world.run_system_once(restore_placed_items).unwrap();
        let (paper, label) = world
            .query::<(&crate::analysis_reports::AnalysisReport, &Label)>()
            .single(&world)
            .unwrap();
        assert_eq!(*paper, report);
        assert_eq!(label.0, "Nothing to see here");
        let (sample, case, custody, label, live) = world
            .query::<(
                &crate::analysis_reports::SampleId,
                &crate::security_case::CaseSample,
                &crate::security_case::CaseCustody,
                &Label,
                &Container,
            )>()
            .single(&world)
            .unwrap();
        assert_eq!((sample.0, case.0, custody.0), (17, 42, 42));
        assert_eq!(label.0, "Totally juice");
        assert_eq!(live.solution.total_volume(), Units::whole(12));
        assert_eq!(
            world
                .query::<&crate::analysis_reports::ReportOutput>()
                .single(&world)
                .unwrap()
                .0,
            analyzer
        );
        world.insert_resource(CachedWorldState::default());
        world.run_system_once(capture_world_cache).unwrap();
        let captured = world.resource::<CachedWorldState>().0.as_ref().unwrap();
        assert_eq!(captured.security, saved.security);
        assert!(captured
            .placed
            .iter()
            .any(|item| matches!(item.placement, PlacementSave::ReportOutput { .. })));
        assert!(captured.placed.iter().any(|item| matches!(
            item.item,
            ItemSave::Annotated {
                sample: Some(17),
                case_sample: Some(42),
                custody: Some(42),
                clipped: None,
                findings: None,
                ..
            }
        )));
    }

    #[test]
    fn a_loose_spy_cartridge_round_trips_through_the_world_snapshot_once() {
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState::default());
        world.insert_resource(CachedWorldState::default());
        world.spawn((
            crate::spy::AssayCartridge { campaign: 42 },
            Transform::from_xyz(3.0, 0.1, -7.0),
        ));

        world.run_system_once(capture_world_cache).unwrap();
        let saved = world.resource::<CachedWorldState>().0.clone().unwrap();
        assert_eq!(saved.placed.len(), 1);
        assert!(matches!(
            saved.placed[0].item,
            ItemSave::AssayCartridge { campaign: 42 }
        ));
        let serialized = ron::to_string(&saved).unwrap();
        let restored: WorldSave = ron::from_str(&serialized).unwrap();

        let mut reloaded = World::new();
        reloaded.insert_resource(db());
        reloaded.insert_resource(PendingWorldState {
            placed: restored.placed,
            ..default()
        });
        reloaded.insert_resource(CachedWorldState::default());
        reloaded.run_system_once(restore_placed_items).unwrap();
        reloaded.run_system_once(capture_world_cache).unwrap();

        let cartridges: Vec<_> = reloaded
            .query::<(&crate::spy::AssayCartridge, &Transform)>()
            .iter(&reloaded)
            .map(|(cartridge, transform)| (cartridge.campaign, transform.translation))
            .collect();
        assert_eq!(cartridges, vec![(42, Vec3::new(3.0, 0.1, -7.0))]);
        assert_eq!(
            reloaded
                .resource::<CachedWorldState>()
                .0
                .as_ref()
                .unwrap()
                .placed
                .len(),
            1,
            "a subsequent save must not clone the loose objective"
        );
    }

    #[test]
    fn a_player_held_spy_cartridge_returns_to_the_same_hand_once() {
        let account = AccountId::from_bytes([7; 16]);
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState::default());
        world.insert_resource(CachedWorldState::default());
        let holder = world
            .spawn((
                PlayerAccount(account),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::from_xyz(1.0, 1.7, 2.0),
                Look {
                    yaw: 0.0,
                    pitch: 0.0,
                },
            ))
            .id();
        world.spawn((
            crate::spy::AssayCartridge { campaign: 42 },
            Transform::default(),
            InventorySlot {
                owner: holder,
                slot: CarrySlot::Hand(Hand::Left),
            },
            HeldBy(holder),
        ));

        world.run_system_once(capture_world_cache).unwrap();
        let saved = world.resource::<CachedWorldState>().0.clone().unwrap();
        assert!(saved.placed.is_empty());
        assert_eq!(saved.players.len(), 1);
        assert_eq!(saved.players[0].items.len(), 1);
        let serialized = ron::to_string(&saved).unwrap();
        let restored: WorldSave = ron::from_str(&serialized).unwrap();

        let mut reloaded = World::new();
        reloaded.insert_resource(db());
        reloaded.insert_resource(PendingWorldState {
            players: restored.players.into(),
            ..default()
        });
        reloaded.insert_resource(CachedWorldState::default());
        let new_holder = reloaded
            .spawn((
                PlayerAccount(account),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::default(),
                Look {
                    yaw: 0.0,
                    pitch: 0.0,
                },
            ))
            .id();
        reloaded.run_system_once(restore_lobby_players).unwrap();
        let items: Vec<_> = reloaded
            .query::<(&crate::spy::AssayCartridge, &InventorySlot, &HeldBy)>()
            .iter(&reloaded)
            .map(|(cartridge, slot, held)| (cartridge.campaign, slot.owner, slot.slot, held.0))
            .collect();
        assert_eq!(
            items,
            vec![(42, new_holder, CarrySlot::Hand(Hand::Left), new_holder)]
        );
        reloaded.run_system_once(capture_world_cache).unwrap();
        let recaptured = reloaded.resource::<CachedWorldState>().0.as_ref().unwrap();
        assert!(recaptured.placed.is_empty());
        assert_eq!(recaptured.players[0].items.len(), 1);
    }

    #[test]
    fn a_chemist_still_knows_what_they_loaded_after_a_reload() {
        let account = AccountId::from_bytes([9; 16]);
        let chemist = |world: &mut World| {
            world
                .spawn((
                    PlayerAccount(account),
                    Chemist {
                        client: ClientId::Server,
                    },
                    Transform::default(),
                    Look::default(),
                ))
                .id()
        };
        let mut world = World::new();
        let chem = db();
        let mut beaker = Container::new(ContainerKind::Beaker);
        let _ = beaker.solution.add(chem.reagent("water"), Units::whole(5));
        world.insert_resource(chem);
        world.insert_resource(PendingWorldState::default());
        world.insert_resource(CachedWorldState::default());
        let holder = chemist(&mut world);
        world.spawn((
            beaker,
            Transform::default(),
            InventorySlot {
                owner: holder,
                slot: CarrySlot::Hand(Hand::Left),
            },
            HeldBy(holder),
            crate::containers::LoadedBy(vec![holder]),
        ));
        world.run_system_once(capture_world_cache).unwrap();
        let saved = world.resource::<CachedWorldState>().0.clone().unwrap();
        let restored: WorldSave = ron::from_str(&ron::to_string(&saved).unwrap()).unwrap();

        let mut reloaded = World::new();
        reloaded.insert_resource(db());
        reloaded.insert_resource(PendingWorldState {
            players: restored.players.into(),
            ..default()
        });
        let new_holder = chemist(&mut reloaded);
        reloaded.run_system_once(restore_lobby_players).unwrap();
        reloaded.run_system_once(restore_physical_world).unwrap();
        let loaders: Vec<_> = reloaded
            .query::<&crate::containers::LoadedBy>()
            .iter(&reloaded)
            .map(|loaded| loaded.0.clone())
            .collect();
        assert_eq!(loaders, vec![vec![new_holder]]);
    }

    #[test]
    fn a_melee_weapon_survives_save_and_restore() {
        let saved = vec![PlacedItemSave {
            transform: TransformSave::from_transform(&Transform::default()),
            placement: PlacementSave::World,
            item: ItemSave::MeleeWeapon(crate::combat::MeleeKind::Wrench),
        }];
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState {
            placed: saved.clone(),
            ..default()
        });
        world.run_system_once(restore_placed_items).unwrap();
        assert_eq!(
            world
                .query::<&crate::combat::MeleeWeapon>()
                .single(&world)
                .unwrap()
                .0,
            crate::combat::MeleeKind::Wrench
        );

        world.insert_resource(CachedWorldState::default());
        world.run_system_once(capture_world_cache).unwrap();
        let captured = world.resource::<CachedWorldState>().0.as_ref().unwrap();
        assert_eq!(captured.placed, saved);
    }

    #[test]
    fn a_carton_from_an_older_save_still_reads_and_is_dropped() {
        // How a posted carton was written before restocking shelved on purchase.
        let item: ItemSave = ron::from_str("Carton((form: ChemicalCharge10, count: 3))").unwrap();
        assert!(item.is_retired());
    }

    /// The bug this covers: quitting used to drop every accepted order and the
    /// crew member waiting on it, because both are plain `DespawnOnExit`
    /// entities that nothing captured.
    /// Saves one accepted water order under `context`, reloads it into a
    /// fresh world, and returns that world.
    fn reload_accepted(context: crate::order_intake::RequestContext) -> World {
        let crew: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../assets/data/station.crew.ron")).unwrap();
        let station = |crew| crate::orders::StationData {
            crew,
            config: ron::from_str(include_str!("../assets/data/station.orders.ron")).unwrap(),
        };
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(station(crew.clone()));
        world.init_resource::<crate::order_intake::IntakeState>();
        world.insert_resource(PendingWorldState::default());
        world.spawn((
            crate::crew::CrewMember {
                name: crew[0].name.clone(),
                role: crew[0].role.clone(),
            },
            crate::orders::Order {
                reagent: db().reagent("water"),
                specific: true,
                minimum_purity: 0.0,
                amount: Units::whole(12),
                plea: "Please.".into(),
                patience: 140.0,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            },
            context,
            crate::order_intake::AcceptedOrder { sequence: 1 },
        ));
        world.insert_resource(CachedWorldState::default());
        world.run_system_once(capture_world_cache).unwrap();
        let captured = world.resource::<CachedWorldState>().0.clone().unwrap();
        let restored: WorldSave = ron::from_str(&ron::ser::to_string(&captured).unwrap()).unwrap();

        let mut reloaded = World::new();
        reloaded.insert_resource(db());
        reloaded.insert_resource(station(crew));
        reloaded.init_resource::<crate::order_intake::IntakeState>();
        reloaded.insert_resource(PendingWorldState {
            accepted: restored.accepted,
            ..default()
        });
        reloaded.run_system_once(restore_accepted_orders).unwrap();
        reloaded.flush();
        reloaded
    }

    #[test]
    fn medical_stock_purpose_survives_an_accepted_order_save() {
        let mut world = World::new();
        let chem = db();
        let order = crate::orders::Order {
            reagent: chem.reagent("kelotane"),
            specific: false,
            minimum_purity: 0.0,
            amount: Units::whole(30),
            plea: "We need more burn medicine.".into(),
            patience: 300.0,
            waited: 41.0,
            remedy: Some(crate::orders::Remedy::Stock(crate::orders::Need::Burns)),
            preferred_form: None,
        };
        let context = crate::order_intake::RequestContext {
            id: 91,
            source: crate::order_intake::RequestSource::MedicalStock,
            campaign: None,
            greeting: crate::order_intake::GreetingKind::Ordinary,
            step: None,
        };
        world.insert_resource(chem);
        world.init_resource::<PendingWorldState>();
        world.init_resource::<CachedWorldState>();
        world.spawn((
            crate::crew::CrewMember {
                name: "Dr. Vance".into(),
                role: "Medical".into(),
            },
            order.clone(),
            context,
            crate::order_intake::AcceptedOrder { sequence: 8 },
        ));
        world.run_system_once(capture_world_cache).unwrap();
        let saved = world.resource::<CachedWorldState>().0.as_ref().unwrap();
        let saved: WorldSave = ron::from_str(&ron::to_string(saved).unwrap()).unwrap();
        assert_eq!(saved.accepted.len(), 1);
        let mut restored = World::new();
        restored.insert_resource(db());
        restored.insert_resource(crate::orders::StationData {
            crew: ron::from_str(include_str!("../assets/data/station.crew.ron")).unwrap(),
            config: ron::from_str(include_str!("../assets/data/station.orders.ron")).unwrap(),
        });
        restored.init_resource::<crate::order_intake::IntakeState>();
        restored.insert_resource(PendingWorldState {
            accepted: saved.accepted,
            ..default()
        });
        assert!(restored
            .resource::<PendingWorldState>()
            .has_medical_stock_orders());
        restored.run_system_once(restore_accepted_orders).unwrap();
        let (actual, actual_context) = restored
            .query::<(&crate::orders::Order, &crate::order_intake::RequestContext)>()
            .single(&restored)
            .unwrap();
        assert_eq!(actual.remedy, order.remedy);
        assert_eq!(actual.amount, Units::whole(30));
        assert_eq!(actual.waited, 41.0);
        assert_eq!(*actual_context, context);
        assert!(!restored
            .resource::<PendingWorldState>()
            .has_medical_stock_orders());
    }

    #[test]
    fn a_medical_stock_bottle_in_transit_restores_once_with_evidence_and_guest_credit() {
        fn resident(world: &mut World) -> Entity {
            world
                .spawn((
                    crate::crew::CrewMember {
                        name: "Dr. Vance".into(),
                        role: "Medical".into(),
                    },
                    crate::crew::StationResident,
                    crate::crew::Ambient::new(0.0),
                    crate::body::Body::default(),
                    crate::body::Bloodstream::default(),
                    Transform::default(),
                ))
                .id()
        }
        let mut source = World::new();
        let chem = db();
        let mut bottle = Container::new(ContainerKind::Bottle);
        let _ = bottle
            .solution
            .add(chem.reagent("rezadone"), Units::whole(25));
        let report = crate::analysis_reports::AnalysisReport::measure(
            &bottle.solution,
            &chem,
            42,
            0.0,
            None,
        );
        source.insert_resource(chem);
        source.init_resource::<PendingWorldState>();
        source.init_resource::<CachedWorldState>();
        let mut spots = crate::utility_ai::UtilitySpots::default();
        spots.insert("medical.aid_intake", Vec3::new(3.0, 0.0, 0.0), 1);
        let mut source_spots = crate::utility_ai::UtilitySpots::default();
        source_spots.insert("medical.aid_intake", Vec3::new(3.0, 0.0, 0.0), 1);
        source.insert_resource(source_spots);
        let account = AccountId::from_bytes([7; 16]);
        // The supplier may have disconnected already. Stable credit must not
        // depend on there being a player entity at snapshot or restore time.
        let carrier = resident(&mut source);
        let bottle = source
            .spawn((
                bottle,
                Transform::default(),
                Label("Rezadone".into()),
                crate::analysis_reports::SampleId(42),
                crate::analysis_reports::ClippedReport(report.clone()),
            ))
            .id();
        {
            let mut commands = source.commands();
            crate::orders::carry_medical_stock(
                &mut commands,
                carrier,
                bottle,
                crate::orders::Need::Burns,
                None,
                Some(account),
            );
        }
        source.flush();
        source.run_system_once(capture_world_cache).unwrap();
        let saved = source.resource::<CachedWorldState>().0.as_ref().unwrap();
        assert_eq!(saved.placed.len(), 1);
        assert!(
            matches!(saved.placed[0].placement, PlacementSave::MedicalStock { supplier: Some(id), .. } if id == account)
        );
        let saved: WorldSave = ron::from_str(&ron::to_string(saved).unwrap()).unwrap();
        let mut restored = World::new();
        restored.insert_resource(db());
        restored.insert_resource(PendingWorldState {
            placed: saved.placed,
            ..default()
        });
        // Nothing is spawned while the map or carrier is still loading.
        restored.run_system_once(restore_placed_items).unwrap();
        assert_eq!(restored.query::<&Container>().iter(&restored).count(), 0);
        restored.insert_resource(spots);
        restored.run_system_once(restore_placed_items).unwrap();
        assert_eq!(restored.query::<&Container>().iter(&restored).count(), 0);
        let carrier = resident(&mut restored);
        restored.run_system_once(restore_placed_items).unwrap();
        restored.run_system_once(restore_placed_items).unwrap();
        assert!(restored.resource::<PendingWorldState>().placed.is_empty());
        let (entity, bottle, label, clipped, sample, held) = restored
            .query::<(
                Entity,
                &Container,
                &Label,
                &crate::analysis_reports::ClippedReport,
                &crate::analysis_reports::SampleId,
                &HeldBy,
            )>()
            .single(&restored)
            .unwrap();
        assert_eq!(bottle.solution.total_volume(), Units::whole(25));
        assert_eq!(label.0, "Rezadone");
        assert_eq!(clipped.0, report);
        assert_eq!(sample.0, 42);
        assert_eq!(held.0, carrier);
        let delivery = restored
            .get::<crate::orders::CarryingFulfillment>(carrier)
            .unwrap();
        assert_eq!(delivery.container, entity);
        assert_eq!(delivery.stock, Some(crate::orders::Need::Burns));
        assert_eq!(delivery.supplier_account, Some(account));
        assert_eq!(restored.query::<&Container>().iter(&restored).count(), 1);
    }

    #[test]
    fn a_reloaded_counter_request_still_counts_for_its_arc() {
        let context = |step| crate::order_intake::RequestContext {
            id: 3,
            source: crate::order_intake::RequestSource::Counter,
            campaign: Some(crate::arc::CampaignId(7)),
            greeting: crate::order_intake::GreetingKind::Campaign,
            step,
        };
        let mut world = reload_accepted(context(Some(2)));
        let counter = world
            .query::<&crate::orders::CounterOrder>()
            .single(&world)
            .copied()
            .unwrap();
        assert_eq!(
            counter,
            crate::orders::CounterOrder {
                campaign: crate::arc::CampaignId(7),
                step: 2
            }
        );

        // Saves from before the step was recorded: an ordinary order.
        let mut old = reload_accepted(context(None));
        let counters = old
            .query::<&crate::orders::CounterOrder>()
            .iter(&old)
            .count();
        assert_eq!(counters, 0);
        assert_eq!(old.query::<&crate::orders::Order>().iter(&old).count(), 1);
    }

    #[test]
    fn an_accepted_order_and_its_crew_member_survive_a_save_and_reload() {
        let water = db().reagent("water");
        let mut world = World::new();
        let crew: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../assets/data/station.crew.ron")).unwrap();
        let def = crew[0].clone();
        world.insert_resource(crate::orders::StationData {
            crew,
            config: ron::from_str(include_str!("../assets/data/station.orders.ron")).unwrap(),
        });
        world.init_resource::<crate::order_intake::IntakeState>();
        world.insert_resource(PendingWorldState::default());

        let order = crate::orders::Order {
            reagent: water,
            specific: true,
            minimum_purity: 0.8,
            amount: Units::whole(12),
            plea: "Please, my crops.".into(),
            patience: 140.0,
            waited: 31.0,
            remedy: None,
            preferred_form: None,
        };
        let context = crate::order_intake::RequestContext {
            id: 9,
            source: crate::order_intake::RequestSource::Ordinary,
            campaign: None,
            greeting: crate::order_intake::GreetingKind::Ordinary,
            step: None,
        };
        world.insert_resource(db());
        world.spawn((
            crate::crew::CrewMember {
                name: def.name.clone(),
                role: def.role.clone(),
            },
            order.clone(),
            context,
            crate::order_intake::AcceptedOrder { sequence: 4 },
        ));

        // Capture, then round-trip through the real on-disk format.
        world.insert_resource(CachedWorldState::default());
        world.run_system_once(capture_world_cache).unwrap();
        let captured = world.resource::<CachedWorldState>().0.clone().unwrap();
        assert_eq!(captured.accepted.len(), 1, "the accepted order is captured");
        let text = ron::ser::to_string(&captured).unwrap();
        let restored: WorldSave = ron::from_str(&text).unwrap();
        assert_eq!(restored, captured);

        // A fresh world loads it: the crew member walks back in still owing it.
        let mut reloaded = World::new();
        reloaded.insert_resource(db());
        reloaded.insert_resource(crate::orders::StationData {
            crew: ron::from_str(include_str!("../assets/data/station.crew.ron")).unwrap(),
            config: ron::from_str(include_str!("../assets/data/station.orders.ron")).unwrap(),
        });
        reloaded.init_resource::<crate::order_intake::IntakeState>();
        reloaded.insert_resource(PendingWorldState {
            accepted: restored.accepted,
            ..default()
        });
        reloaded.run_system_once(restore_accepted_orders).unwrap();
        reloaded.flush();

        let (member, live, live_context, accepted) = reloaded
            .query::<(
                &crate::crew::CrewMember,
                &crate::orders::Order,
                &crate::order_intake::RequestContext,
                &crate::order_intake::AcceptedOrder,
            )>()
            .single(&reloaded)
            .unwrap();
        assert_eq!(member.name, def.name);
        assert_eq!(live.reagent, order.reagent);
        assert_eq!(live.amount, order.amount);
        assert_eq!(live.patience, order.patience);
        assert_eq!(live.waited, order.waited, "patience already spent is kept");
        assert!(live.specific);
        assert_eq!(live.minimum_purity, 0.8);
        assert_eq!(*live_context, context);
        assert_eq!(accepted.sequence, 4);
        assert!(
            reloaded.resource::<PendingWorldState>().accepted.is_empty(),
            "a restored order is not owed twice"
        );
    }

    #[test]
    fn previous_world_format_needs_no_security_or_new_annotations() {
        let saved: WorldSave = ron::from_str("(version:5,players:[],placed:[])").unwrap();
        assert_eq!(
            saved.security,
            crate::security_case::SecurityCaseState::default()
        );
        let annotated: ItemSave = ron::from_str(
            "Annotated(item:Deterrent(charges:3),label:Some(\"Coffee\"),sample:None)",
        )
        .unwrap();
        assert!(matches!(
            annotated,
            ItemSave::Annotated {
                case_sample: None,
                custody: None,
                clipped: None,
                findings: None,
                ..
            }
        ));
    }

    #[test]
    fn version_one_player_without_account_identity_remains_readable() {
        let save: WorldSave =
            ron::from_str("(version:1,players:[(host:true,position:(1.0,1.7,2.0))],placed:[])")
                .unwrap();
        assert_eq!(save.players[0].account, None);
        assert!(save.players[0].host);
    }

    #[test]
    fn every_saved_lobby_player_keeps_their_active_hand() {
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState::default());
        let host = world
            .spawn((
                PlayerAccount(AccountId::from_bytes([1; 16])),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::from_xyz(1.0, 1.7, 2.0),
                Look {
                    yaw: 0.4,
                    pitch: 0.0,
                },
            ))
            .id();
        let connection = world.spawn_empty().id();
        let guest = world
            .spawn((
                PlayerAccount(AccountId::from_bytes([2; 16])),
                Chemist {
                    client: ClientId::Client(connection),
                },
                Transform::from_xyz(3.0, 1.7, 4.0),
                Look {
                    yaw: -0.8,
                    pitch: 0.0,
                },
            ))
            .id();
        for (owner, slot) in [
            (host, CarrySlot::Hand(Hand::Right)),
            (guest, CarrySlot::Pack(1)),
        ] {
            let mut item = world.spawn((
                Container::new(ContainerKind::Beaker),
                Transform::default(),
                InventorySlot { owner, slot },
            ));
            // `HeldBy` belongs only on what is actually in a hand — the same
            // invariant `handle_move_item` maintains.
            if slot.is_hand() {
                item.insert(HeldBy(owner));
            }
        }

        #[derive(Resource)]
        struct Captured(WorldSave);
        fn capture(
            mut commands: Commands,
            db: Res<ChemDb>,
            pending: Res<PendingWorldState>,
            source: SnapshotSource,
        ) {
            commands.insert_resource(Captured(capture_world(&source, &db, &pending)));
        }
        world.run_system_once(capture).unwrap();
        world.flush();
        let captured = world.resource::<Captured>();
        assert_eq!(captured.0.players.len(), 2);
        assert!(captured
            .0
            .players
            .iter()
            .all(|player| player.items.len() == 1));
        // Where each item was carried has to survive the round trip, or a
        // stowed item would come back in a hand for everyone to see.
        let mut carried: Vec<_> = captured
            .0
            .players
            .iter()
            .map(|player| (player.items[0].carry, player.items[0].active))
            .collect();
        carried.sort_by_key(|(slot, _)| format!("{slot:?}"));
        assert_eq!(
            carried,
            vec![
                (Some(CarrySlot::Hand(Hand::Right)), true),
                (Some(CarrySlot::Pack(1)), false),
            ]
        );
    }

    /// A save written before hands existed knew four equal cells and which
    /// one was selected. It has to come back as a chemist holding the item
    /// they were actually holding, with the rest stowed — not as four items
    /// competing for two hands.
    #[test]
    fn a_pre_backpack_save_migrates_its_hotbar_into_a_hand_and_the_pack() {
        let legacy = |slot: u8, active: bool| InventoryItemSave {
            slot,
            active,
            carry: None,
            item: ItemSave::Container(ContainerSave {
                agitation: Vec::new(),
                manufacturing: crate::knowledge::mastery::ManufacturingBatch::default(),
                kind: ContainerKind::Beaker,
                solution: SolutionSave {
                    temperature: Kelvin::AMBIENT.0,
                    reagents: Vec::new(),
                },
                label: None,
                loaded_by: Vec::new(),
            }),
        };
        assert_eq!(
            legacy(2, true).carry_slot(),
            Some(CarrySlot::Hand(Hand::Right)),
            "the cell that was selected is the one in hand"
        );
        for slot in 0..BACKPACK_SLOTS {
            assert_eq!(
                legacy(slot, false).carry_slot(),
                Some(CarrySlot::Pack(slot)),
                "an unselected cell keeps its place in the pack"
            );
        }
        // A newer save says where the item is outright, and that always wins.
        let mut explicit = legacy(0, true);
        explicit.carry = Some(CarrySlot::Pack(3));
        assert_eq!(explicit.carry_slot(), Some(CarrySlot::Pack(3)));

        // A pack index off the end of the backpack is refused rather than
        // creating a cell nothing can reach.
        let mut nonsense = legacy(0, false);
        nonsense.carry = Some(CarrySlot::Pack(BACKPACK_SLOTS + 2));
        assert_eq!(nonsense.carry_slot(), None);
    }

    #[test]
    fn tertiary_delivery_slot_survives_world_save_serialization() {
        let mut world = World::new();
        world.insert_resource(db());
        world.insert_resource(PendingWorldState::default());
        let window = world
            .spawn((
                Machine::new(MachineKind::DeliveryWindow),
                Transform::from_xyz(4.0, 1.0, 2.0),
            ))
            .id();
        world.spawn((
            Container::new(ContainerKind::LargeBeaker),
            Transform::from_xyz(4.6, 1.2, 2.0),
            InSlotC(window),
        ));

        #[derive(Resource)]
        struct Captured(WorldSave);
        fn capture(
            mut commands: Commands,
            db: Res<ChemDb>,
            pending: Res<PendingWorldState>,
            source: SnapshotSource,
        ) {
            commands.insert_resource(Captured(capture_world(&source, &db, &pending)));
        }
        world.run_system_once(capture).unwrap();
        world.flush();

        let saved = &world.resource::<Captured>().0;
        assert_eq!(saved.version, WORLD_FORMAT_VERSION);
        assert!(matches!(
            saved.placed[0].placement,
            PlacementSave::Machine {
                slot: MachineSlot::Tertiary,
                ..
            }
        ));
        let text = ron::ser::to_string(saved).unwrap();
        let restored: WorldSave = ron::from_str(&text).unwrap();
        assert_eq!(restored, *saved);
    }

    #[test]
    fn packager_restores_the_new_staging_slot_and_keeps_legacy_secondary_glassware_loose() {
        let mut world = World::new();
        let db = db();
        let make = |kind, slot| PlacedItemSave {
            transform: TransformSave::from_transform(&Transform::default()),
            placement: PlacementSave::Machine {
                machine: MachineLocator {
                    kind: MachineKind::Packager,
                    position: [0.0; 3],
                    id: None,
                },
                slot,
            },
            item: ItemSave::Container(ContainerSave::from_live(&Container::new(kind), None, &db)),
        };
        let pending = PendingWorldState {
            placed: vec![
                make(ContainerKind::LargeBeaker, MachineSlot::PackagerStaging),
                make(ContainerKind::Bottle, MachineSlot::Tertiary),
                make(ContainerKind::Beaker, MachineSlot::Secondary),
            ],
            ..default()
        };
        world.insert_resource(db);
        world.insert_resource(pending);
        let machine = world
            .spawn((Machine::new(MachineKind::Packager), Transform::default()))
            .id();
        world.run_system_once(restore_placed_items).unwrap();
        for (container, stage, output) in world
            .query::<(&Container, Option<&InSlotB>, Option<&InSlotC>)>()
            .iter(&world)
        {
            match container.kind {
                ContainerKind::LargeBeaker => assert_eq!(stage.map(|slot| slot.0), Some(machine)),
                ContainerKind::Bottle => assert_eq!(output.map(|slot| slot.0), Some(machine)),
                ContainerKind::Beaker => assert!(stage.is_none() && output.is_none()),
                _ => panic!("unexpected restored vessel"),
            }
        }
        assert_eq!(world.query::<&Container>().iter(&world).count(), 3);
    }

    #[test]
    fn host_and_returning_guest_receive_their_saved_positions_and_hands() {
        let mut world = World::new();
        world.insert_resource(db());
        let host_account = AccountId::from_bytes([1; 16]);
        let guest_account = AccountId::from_bytes([2; 16]);
        let held = |account, host, position, active_hand, slot: CarrySlot, kind| PlayerSave {
            account: Some(account),
            host,
            position,
            yaw: if host { 0.25 } else { -0.75 },
            active_hand,
            physical: None,
            items: vec![InventoryItemSave {
                slot: 0,
                active: slot.is_hand(),
                carry: Some(slot),
                item: ItemSave::Container(ContainerSave {
                    agitation: Vec::new(),
                    manufacturing: crate::knowledge::mastery::ManufacturingBatch::default(),
                    kind,
                    solution: SolutionSave {
                        temperature: Kelvin::AMBIENT.0,
                        reagents: Vec::new(),
                    },
                    label: None,
                    loaded_by: Vec::new(),
                }),
            }],
        };
        world.insert_resource(PendingWorldState {
            loaded_from_disk: true,
            write_blocked: false,
            // Deliberately wrong legacy host flags: exact account identity
            // must win once a version-two save has it.
            players: [
                held(
                    host_account,
                    false,
                    [1.0, 1.7, 2.0],
                    Hand::Left,
                    CarrySlot::Hand(Hand::Right),
                    ContainerKind::LargeBeaker,
                ),
                held(
                    guest_account,
                    true,
                    [5.0, 1.7, 6.0],
                    Hand::Right,
                    CarrySlot::Pack(1),
                    ContainerKind::Bottle,
                ),
            ]
            .into(),
            placed: Vec::new(),
            accepted: Vec::new(),
            ..default()
        });
        let host = world
            .spawn((
                PlayerAccount(host_account),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::default(),
                Look::default(),
            ))
            .id();
        let connection = world.spawn_empty().id();
        let guest = world
            .spawn((
                PlayerAccount(guest_account),
                Chemist {
                    client: ClientId::Client(connection),
                },
                Transform::default(),
                Look::default(),
            ))
            .id();

        world.run_system_once(restore_lobby_players).unwrap();
        world.flush();

        assert_eq!(world.get::<Transform>(host).unwrap().translation.x, 1.0);
        assert_eq!(world.get::<Transform>(guest).unwrap().translation.x, 5.0);
        assert_eq!(world.get::<ActiveHand>(host), Some(&ActiveHand(Hand::Left)));
        assert_eq!(
            world.get::<ActiveHand>(guest),
            Some(&ActiveHand(Hand::Right))
        );
        let mut inventory = world.query::<(&InventorySlot, &Container)>();
        let carried: Vec<(Entity, CarrySlot, ContainerKind)> = inventory
            .iter(&world)
            .map(|(slot, container)| (slot.owner, slot.slot, container.kind))
            .collect();
        assert!(carried.contains(&(
            host,
            CarrySlot::Hand(Hand::Right),
            ContainerKind::LargeBeaker
        )));
        assert!(carried.contains(&(guest, CarrySlot::Pack(1), ContainerKind::Bottle)));
        assert!(world.resource::<PendingWorldState>().players.is_empty());
    }
}

#[cfg(test)]
mod bench_persistence_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn a_pending_saved_reactor_is_not_replaced_by_an_empty_default() {
        let mut world = World::new();
        world.insert_resource(ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../assets/data/chem.reagents.ron"),
                include_str!("../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        ));
        let at = Vec3::new(2.0, 0.475, -2.2);
        let bench = world
            .spawn((
                Machine::new(MachineKind::SynthesisBench),
                crate::bench::BenchState::default(),
                Transform::from_translation(at),
                crate::lab::MachineSpotId("bench.main".into()),
            ))
            .id();
        let mut old = Container::new(ContainerKind::Beaker);
        let water = world.resource::<ChemDb>().reagent("water");
        let _ = old.solution.add_profiled(water, Units::whole(30), 0.8, 6.0);
        let saved = ContainerSave::from_live(&old, None, world.resource::<ChemDb>());
        world.insert_resource(PendingWorldState {
            placed: vec![PlacedItemSave {
                transform: TransformSave::from_transform(&Transform::default()),
                placement: PlacementSave::Machine {
                    machine: MachineLocator {
                        kind: MachineKind::SynthesisBench,
                        position: at.to_array(),
                        id: Some("bench.main".into()),
                    },
                    slot: MachineSlot::Bench(crate::bench::BenchSocket::Reaction),
                },
                item: ItemSave::Container(saved.clone()),
            }],
            ..default()
        });
        world
            .run_system_once(crate::bench::ensure_fixed_vessels)
            .unwrap();
        // The pending reactor leaves its socket vacant while the other vessels spawn.
        assert_eq!(
            world
                .query::<&crate::bench::InBench>()
                .iter(&world)
                .map(|slot| slot.socket)
                .collect::<Vec<_>>(),
            [
                crate::bench::BenchSocket::FeedA,
                crate::bench::BenchSocket::FeedB,
                crate::bench::BenchSocket::Catalyst,
            ]
        );
        world.resource_mut::<PendingWorldState>().placed.clear();
        let (live, _) = saved.into_live(world.resource::<ChemDb>());
        let reactor = world
            .spawn((
                live,
                crate::bench::InBench {
                    bench,
                    socket: crate::bench::BenchSocket::Reaction,
                },
            ))
            .id();
        world
            .run_system_once(crate::bench::ensure_fixed_vessels)
            .unwrap();
        world
            .run_system_once(crate::bench::ensure_fixed_vessels)
            .unwrap();
        // Each built-in vessel exists exactly once.
        assert_eq!(
            world.query::<&crate::bench::InBench>().iter(&world).count(),
            4
        );
        let fixed = world.get::<Container>(reactor).unwrap();
        assert_eq!(fixed.solution.max_volume(), Units::whole(100));
        assert_eq!(fixed.solution.volume_of(water), Units::whole(30));
        assert!((fixed.solution.purity_of(water) - 0.8).abs() < 0.0001);
    }
    #[test]
    fn a_legacy_feed_keeps_its_liquid_and_returns_one_empty_beaker() {
        use bevy::ecs::system::RunSystemOnce;
        use crate::bench::{BenchSocket, InBench};
        let mut world = World::new();
        let bench = world.spawn((Machine::new(MachineKind::SynthesisBench),
            crate::bench::BenchState::default(), Transform::default())).id();
        let mut old = Container::new(ContainerKind::Beaker);
        let water = chem_sim::ReagentId(0);
        let _ = old.solution.add_profiled(water, Units::whole(20), 0.8, 5.0);
        let feed = world.spawn((old, InBench { bench, socket: BenchSocket::FeedA },
            crate::bench::LegacyFeedVessel, crate::labels::Label("My source".into()),
            Transform::default())).id();
        for _ in 0..2 {
            world.run_system_once(crate::bench::ensure_fixed_vessels).unwrap();
        }
        let loaded = world.get::<Container>(feed).unwrap();
        assert_eq!(loaded.kind, ContainerKind::LargeBeaker);
        assert_eq!(loaded.solution.volume_of(water), Units::whole(20));
        assert!((loaded.solution.purity_of(water) - 0.8).abs() < 0.001);
        let loose: Vec<_> = world.query_filtered::<(&Container, &crate::labels::Label), Without<InBench>>()
            .iter(&world).collect();
        assert_eq!(loose.len(), 1);
        assert_eq!(loose[0].0.kind, ContainerKind::Beaker);
        assert!(loose[0].0.solution.is_empty());
        assert_eq!(loose[0].1.0, "My source");
    }

    #[test]
    fn bench_setups_kits_unfinished_material_and_batch_credits_survive_the_world_snapshot() {
        let mut world = World::new();
        world.insert_resource(ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../assets/data/chem.reagents.ron"),
                include_str!("../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        ));
        world.insert_resource(PendingWorldState::default());
        let mut state = crate::bench::BenchState {
            modules: [true, false, true, false],
            temperature: 330.0,
            powered: true,
            ..default()
        };
        state.feeds[0] = chem_sim::MeteredFlow {
            rate: 2.0,
            target: Some(Units::whole(10)),
            delivered: Units::whole(4),
            running: true,
        };
        state.clock = 0.05;
        let bench = world
            .spawn((
                Machine::new(MachineKind::SynthesisBench),
                Transform::from_xyz(2.0, 0.475, -2.2),
                crate::lab::MachineSpotId("bench.main".into()),
                state.clone(),
            ))
            .id();
        let mut container = Container::new(ContainerKind::LargeBeaker);
        let wip = world.resource::<ChemDb>().reagent("synthflesh_unfinished");
        let _ = container
            .solution
            .add_profiled(wip, Units::whole(30), 0.8, 7.0);
        container.solution.temperature = Kelvin(330.0);
        let mut ledger = crate::knowledge::mastery::ManufacturingBatch::default();
        ledger.methods.insert(
            "synthflesh".into(),
            crate::knowledge::mastery::BatchEvidence {
                practice_credited: true,
                produced: Units::whole(6),
                ..default()
            },
        );
        world.spawn((
            container,
            ledger.clone(),
            Transform::default(),
            crate::bench::InBench {
                bench,
                socket: crate::bench::BenchSocket::Reaction,
            },
        ));
        #[derive(Resource)]
        struct Captured(WorldSave);
        fn capture(
            mut commands: Commands,
            db: Res<ChemDb>,
            pending: Res<PendingWorldState>,
            source: SnapshotSource,
        ) {
            commands.insert_resource(Captured(capture_world(&source, &db, &pending)));
        }
        world.run_system_once(capture).unwrap();
        world.flush();
        let save = &world.resource::<Captured>().0;
        assert_eq!(save.machines[0].bench.as_ref(), Some(&state));
        assert_eq!(save.placed.len(), 1);
        let sample = save
            .placed
            .iter()
            .find(|i| matches!(i.item, ItemSave::Container(_)))
            .unwrap();
        assert!(matches!(
            sample.placement,
            PlacementSave::Machine {
                slot: MachineSlot::Bench(crate::bench::BenchSocket::Reaction),
                ..
            }
        ));
        let text = ron::to_string(save).unwrap();
        let restored: WorldSave = ron::from_str(&text).unwrap();
        assert_eq!(&restored, save);
        let ItemSave::Container(saved) = sample.item.clone() else {
            unreachable!()
        };
        assert_eq!(saved.manufacturing, ledger);
        let (restored, _) = saved.into_live(world.resource::<ChemDb>());
        assert_eq!(restored.solution.volume_of(wip), Units::whole(30));
        assert_eq!(restored.solution.temperature, Kelvin(330.0));
    }
}
