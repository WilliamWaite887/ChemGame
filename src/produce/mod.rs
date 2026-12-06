//! Botany produce: the grinder's supply chain.
//!
//! Produce is a carryable item rather than a container. That distinction
//! matters: a [`Container`](crate::containers::Container) holds a solution and
//! can be graded at the delivery window, and a plant that could be handed to a
//! waiting crew member as if it were medicine would be nonsense. Everything
//! else about carrying — the one-hand rule, dropping, the held-item visual —
//! keys off `HeldBy` and works on produce unchanged.
//!
//! Supply comes through the door like everything else in this lab, but not on
//! a clock anymore: a botanist walks in only when sent — bought as one of her
//! own curated packs (`shift::NpcRequisitionKind::IvyPack`, spent against her
//! own personal standing) or as an impersonal balanced crate
//! (`shift::RequisitionKind::ProduceCrate`, spent against Cargo's). Both
//! routes end here, at [`spawn_named_delivery`], which is everything a
//! scheduled haul used to do on its own timer, now driven by a purchase
//! instead. The haul is posted into the lab's [`crate::mailbox`].

use bevy::prelude::*;
use bevy_common_assets::ron::RonAssetPlugin;
use bevy_replicon::prelude::*;
use chem_sim::{ReagentId, ReagentRegistry, Units};
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chem_data::ChemDb;
use crate::containers::StackKey;
use crate::crew::{CrewMember, CrewPhase, CrewRoute};
use crate::mailbox::{Mail, Parcel};
use crate::net::is_authority;
use crate::orders::StationData;
use crate::radio::{channel_for, RadioEntry, RadioLog};
use crate::AppState;

pub struct ProducePlugin;

impl Plugin for ProducePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(RonAssetPlugin::<ProduceConfig>::new(&["produce.ron"]))
            .add_systems(Startup, start_loading)
            .add_systems(
                Update,
                (
                    // The catalog is not server state: both ends need it to
                    // name what is in the hopper, so it is not authority-gated.
                    promote_produce_data,
                    // Couriers are spawned by a purchase, elsewhere
                    // (`shift::handle_requisition`/`handle_npc_requisition`);
                    // walking them in and unloading them is still the
                    // server's business.
                    unload_produce.run_if(is_authority),
                    // Drawing what turned up is everyone's.
                    dress_produce,
                )
                    .chain()
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

/// `assets/data/station.produce.ron`, as written.
#[derive(Asset, TypePath, Deserialize)]
pub struct ProduceConfig {
    /// Crew member who brings it, looked up in the roster by name.
    pub courier: String,
    /// How many items an impersonal, Cargo-funded crate contains — see
    /// `shift::RequisitionKind::ProduceCrate`. One of Botanist Ivy's own
    /// packs is a fixed composition instead (`ProducePackDef.items`), so
    /// this range is only ever consulted for the untargeted crate.
    pub items_per_delivery: (u32, u32),
    pub kinds: Vec<ProduceDef>,
    /// Themed bundles Botanist Ivy sells from her own standing. Empty is
    /// legal — a `station.produce.ron` written before packs existed still
    /// parses, it just has nothing to sell yet.
    #[serde(default)]
    pub packs: Vec<ProducePackDef>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProduceDef {
    pub id: String,
    pub name: String,
    pub color: [f32; 3],
    /// Reagents released per item, in absolute units. Grinding is extraction,
    /// not a reaction, so these are quantities rather than ratios.
    pub yields: Vec<(String, Units)>,
}

/// One themed pack, as authored: a fixed, known composition rather than a
/// random draw, so what the shop lists is exactly what shows up at the
/// counter.
#[derive(Clone, Debug, Deserialize)]
pub struct ProducePackDef {
    pub id: String,
    pub label: String,
    pub blurb: String,
    /// In the seller's own standing — see `shift::NpcRequisitionKind`.
    pub cost: i32,
    /// `(produce id, count)` pairs. A produce id that does not resolve to a
    /// real [`ProduceDef`] warns and drops, the same leniency `yields`
    /// already gets — a content typo costs that one line of the pack, not
    /// the whole purchase.
    pub items: Vec<(String, u32)>,
}

/// An interned produce handle, the same shape as `ReagentId`.
///
/// A plain index keeps replication to a `u32`. Both ends load the same data
/// file, which the network compatibility fingerprint includes explicitly.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct ProduceId(pub u32);

impl ProduceId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A loaded produce kind, with its yields resolved to reagent ids.
pub struct ProduceKind {
    pub id: ProduceId,
    pub name: String,
    pub color: [f32; 3],
    /// What one item grinds to at [`CropQuality::Good`]; see
    /// [`Self::yields_at`].
    pub yields: Vec<(ReagentId, Units)>,
    /// Whether any of what it grinds to is a poison. Read off the chemistry,
    /// so a new toxic crop needs no flag of its own. Service never cooks one.
    pub hazardous: bool,
    /// The plant fibre it grinds to, if it is a plant. Quality scales
    /// everything else, never this.
    fibre: Option<ReagentId>,
}

impl ProduceKind {
    /// Whether Botany can grow it: it grinds to plant fibre. A venom sac or
    /// a geode comes in by crate, not out of a bed.
    pub fn plantable(&self) -> bool {
        self.fibre.is_some()
    }

    /// What one item of this quality puts into the beaker. Only the extract
    /// scales: a well-kept plant is bigger and cleaner, not more fibrous.
    pub fn yields_at(&self, quality: CropQuality) -> impl Iterator<Item = (ReagentId, Units)> + '_ {
        let scale = quality.extract_scale();
        self.yields.iter().map(move |&(id, amount)| {
            if scale == 1.0 || Some(id) == self.fibre {
                (id, amount)
            } else {
                (id, Units::whole((amount.as_f64() * scale).round() as i32))
            }
        })
    }

    /// Everything one item of this quality puts into the beaker. Checked
    /// against remaining capacity before grinding, so a full beaker refuses
    /// the item rather than swallowing it.
    pub fn total_yield(&self, quality: CropQuality) -> Units {
        self.yields_at(quality).map(|(_, amount)| amount).sum()
    }
}

/// How well a crop was grown, set by how well Botany was kept stocked while
/// it grew (`utility_ai::botany`). Bought produce comes in at `Good`.
#[derive(
    Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize,
)]
pub enum CropQuality {
    Poor,
    Fair,
    #[default]
    Good,
    Prime,
}

impl CropQuality {
    /// From a bed's mean stock score, 0 (bare) to 1 (fully stocked).
    pub fn from_score(score: f32) -> Self {
        match score {
            s if s < 0.35 => Self::Poor,
            s if s < 0.6 => Self::Fair,
            s if s < 0.85 => Self::Good,
            _ => Self::Prime,
        }
    }

    fn extract_scale(self) -> f64 {
        match self {
            Self::Poor => 0.6,
            Self::Fair => 0.8,
            Self::Good => 1.0,
            Self::Prime => 1.3,
        }
    }

    /// Filled pips out of [`Self::PIPS`].
    pub fn pips(self) -> usize {
        self as usize + 1
    }

    pub const PIPS: usize = 4;

    pub fn label(self) -> &'static str {
        match self {
            Self::Poor => "Poor",
            Self::Fair => "Fair",
            Self::Good => "Good",
            Self::Prime => "Prime",
        }
    }
}

/// An interned pack handle, the same shape as [`ProduceId`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct ProducePackId(pub u32);

/// A loaded pack, with its items resolved to produce ids.
pub struct ProducePack {
    pub id: ProducePackId,
    pub label: String,
    pub blurb: String,
    pub cost: i32,
    pub items: Vec<(ProduceId, u32)>,
}

impl ProducePack {
    /// Expands the `(kind, count)` composition into one entry per physical
    /// item — the flat shape [`spawn_named_delivery`] wants.
    pub fn expand_items(&self) -> Vec<ProduceId> {
        self.items
            .iter()
            .flat_map(|(id, count)| std::iter::repeat_n(*id, *count as usize))
            .collect()
    }
}

/// Every produce kind and pack in the game.
#[derive(Resource)]
pub struct ProduceCatalog {
    kinds: Vec<ProduceKind>,
    packs: Vec<ProducePack>,
    courier: String,
    items_per_delivery: (u32, u32),
}

impl ProduceCatalog {
    /// Resolves yield keys to reagent ids, and pack item keys to produce ids.
    ///
    /// A key naming something that does not exist is a content bug, but it
    /// should cost that one yield or pack line rather than the whole shift —
    /// so it warns and drops. `every_produce_yield_names_a_real_reagent`/
    /// `every_pack_item_names_a_real_produce` are what actually stop it
    /// reaching a player.
    pub fn from_config(config: &ProduceConfig, reagents: &ReagentRegistry) -> Self {
        let kinds: Vec<ProduceKind> = config
            .kinds
            .iter()
            .enumerate()
            .map(|(index, def)| {
                let yields: Vec<(ReagentId, Units)> = def
                    .yields
                    .iter()
                    .filter_map(|(key, amount)| match reagents.id_of(key) {
                        Some(id) => Some((id, *amount)),
                        None => {
                            warn!("produce '{}' yields unknown reagent '{key}'", def.id);
                            None
                        }
                    })
                    .collect();
                let fibre = reagents
                    .id_of("plant_fibre")
                    .filter(|fibre| yields.iter().any(|(id, _)| id == fibre));
                let hazardous = yields.iter().any(|(id, _)| {
                    reagents
                        .get(*id)
                        .categories
                        .contains(&chem_sim::Category::Poisons)
                });
                ProduceKind {
                    id: ProduceId(index as u32),
                    name: def.name.clone(),
                    color: def.color,
                    yields,
                    hazardous,
                    fibre,
                }
            })
            .collect();

        let packs = config
            .packs
            .iter()
            .enumerate()
            .map(|(index, def)| ProducePack {
                id: ProducePackId(index as u32),
                label: def.label.clone(),
                blurb: def.blurb.clone(),
                cost: def.cost,
                items: def
                    .items
                    .iter()
                    .filter_map(|(key, count)| {
                        match config.kinds.iter().position(|kind| &kind.id == key) {
                            Some(position) => Some((ProduceId(position as u32), *count)),
                            None => {
                                warn!("produce pack '{}' names unknown produce '{key}'", def.id);
                                None
                            }
                        }
                    })
                    .collect(),
            })
            .collect();

        ProduceCatalog {
            kinds,
            packs,
            courier: config.courier.clone(),
            items_per_delivery: config.items_per_delivery,
        }
    }

    pub fn get(&self, id: ProduceId) -> &ProduceKind {
        &self.kinds[id.index()]
    }

    pub fn iter(&self) -> impl Iterator<Item = &ProduceKind> {
        self.kinds.iter()
    }

    /// The most items one balanced crate can hold.
    pub fn max_per_delivery(&self) -> usize {
        self.items_per_delivery.1 as usize
    }

    pub fn packs(&self) -> &[ProducePack] {
        &self.packs
    }

    pub fn pack(&self, id: ProducePackId) -> Option<&ProducePack> {
        self.packs.get(id.0 as usize)
    }

    /// Who sells the packs, and who an impersonal crate is delivered by —
    /// looked up in the roster by this name.
    pub fn courier_name(&self) -> &str {
        &self.courier
    }
}

/// Radius of a produce item, in metres.
const ITEM_RADIUS: f32 = 0.07;

/// Shared mesh, and one material per kind so a poppy reads as a poppy across
/// the room.
#[derive(Resource)]
pub struct ProduceAssets {
    mesh: Handle<Mesh>,
    materials: Vec<Handle<StandardMaterial>>,
}

#[derive(Resource)]
struct PendingProduceData(Handle<ProduceConfig>);

fn start_loading(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(PendingProduceData(assets.load("data/station.produce.ron")));
}

/// Turns the loaded RON into a catalog once the chemistry data is available.
///
/// Yields are written as reagent keys, so this cannot run before `ChemDb`
/// exists — the same ordering `promote_station_data` deals with.
fn promote_produce_data(
    mut commands: Commands,
    db: Option<Res<ChemDb>>,
    pending: Option<Res<PendingProduceData>>,
    asset_server: Res<AssetServer>,
    mut configs: ResMut<Assets<ProduceConfig>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let (Some(db), Some(pending)) = (db, pending) else {
        return;
    };
    let Some(config) = configs.remove(&pending.0) else {
        return;
    };

    let catalog = ProduceCatalog::from_config(&config, &db.reagents);
    // `tools/gen_produce_textures.py` already bakes each kind's own `color`
    // into its mottled texture, so `base_color` stays white here — it
    // multiplies with the texture in `StandardMaterial`, and tinting an
    // already-tinted texture a second time would just darken it.
    let handles = config
        .kinds
        .iter()
        .map(|def| {
            let texture: Handle<Image> =
                asset_server.load(format!("textures/items/produce_{}.png", def.id));
            materials.add(StandardMaterial {
                base_color_texture: Some(texture),
                perceptual_roughness: 0.75,
                ..default()
            })
        })
        .collect();

    info!("produce loaded: {} kinds", config.kinds.len());

    commands.insert_resource(ProduceAssets {
        mesh: meshes.add(Sphere::new(ITEM_RADIUS)),
        materials: handles,
    });
    commands.insert_resource(catalog);
    commands.remove_resource::<PendingProduceData>();
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

/// A carryable plant, waiting to be ground, and how well it was grown.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Produce(pub ProduceId, pub CropQuality);

/// Puts a produce item in the world and returns its entity.
///
/// Which plants are on the counter is shared lab state; the mesh and material
/// are not, and each end builds those itself in [`dress_produce`].
pub fn spawn_produce(commands: &mut Commands, produce: Produce, position: Vec3) -> Entity {
    commands
        .spawn((
            produce,
            Transform::from_translation(position),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

/// Gives every produce item its mesh and its name.
///
/// Both come from the catalog, which both ends load from the same file, so
/// nothing about appearance has to cross the wire.
fn dress_produce(
    mut commands: Commands,
    catalog: Option<Res<ProduceCatalog>>,
    assets: Option<Res<ProduceAssets>>,
    items: Query<(Entity, &Produce), Added<Produce>>,
) {
    let (Some(catalog), Some(assets)) = (catalog, assets) else {
        return;
    };

    for (entity, produce) in &items {
        let kind = produce.0;
        crate::containers::dress_item_visual(
            &mut commands,
            entity,
            assets.mesh.clone(),
            assets.materials[kind.index()].clone(),
            format!("{} {}", produce.1.label(), catalog.get(kind).name),
        );
    }
}

// ---------------------------------------------------------------------------
// Delivery
// ---------------------------------------------------------------------------

/// Chemistry an item picked up in the soil it grew in, beyond its own: leftover
/// pesticide, a tainted fertiliser (see `utility_ai::botany`). It goes wherever
/// the item goes, into a meal or through the grinder into a beaker.
///
/// Authority-only, never replicated: looking at a tomato must not tell anyone
/// what it was sprayed with.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct ProduceResidue(pub chem_sim::Solution);

/// A courier walking in with an armful of produce.
#[derive(Component)]
pub(crate) struct ProduceDelivery {
    items: Vec<ProduceId>,
}

/// Builds one haul from the least-stocked physical specimens.
fn balanced_delivery_items(
    catalog: &ProduceCatalog,
    present: impl IntoIterator<Item = ProduceId>,
    count: u32,
    rng: &mut impl Rng,
) -> Vec<ProduceId> {
    let mut stock = vec![0_u32; catalog.kinds.len()];
    for id in present {
        if let Some(amount) = stock.get_mut(id.index()) {
            *amount += 1;
        }
    }

    let mut delivery = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let Some(lowest) = stock.iter().copied().min() else {
            break;
        };
        let Some(kind) = catalog
            .iter()
            .filter(|kind| stock[kind.id.index()] == lowest)
            .choose(rng)
        else {
            break;
        };
        stock[kind.id.index()] += 1;
        delivery.push(kind.id);
    }
    delivery
}

/// True while `name` is already in the room — queuing for an order,
/// mid-delivery, or otherwise present. She is in the ordinary crew roster
/// too, so without this check a second purchase landing while she is
/// already at the counter would put two of her in the room at once.
pub fn courier_present(
    name: &str,
    present_crew: &Query<&CrewMember, crate::crew::NotResident>,
) -> bool {
    present_crew.iter().any(|member| member.name == name)
}

/// Sends `name` (looked up in the roster) to the mailbox's lobby face
/// carrying `items`, with their space in it reserved from now on.
///
/// Ivy also lives in Botany, so the resident walks over when she can, and a
/// second Ivy is spawned only when the station has none.
///
/// Returns whether anyone is bringing it: no room for the whole haul, a name
/// not found on the roster, or a resident who is down or busy, and the caller
/// refunds the purchase. `owed` is what is already paid for and not yet on its
/// way; see [`Mail::fits`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_named_delivery(
    commands: &mut Commands,
    residents: &mut crate::crew::AvailableResidents,
    station: &StationData,
    catalog: &ProduceCatalog,
    mail: &mut Mail,
    owed: &[Option<StackKey>],
    name: &str,
    items: Vec<ProduceId>,
) -> bool {
    if items.is_empty() {
        return false;
    }
    let Some(spot) = mail.posting_spot() else {
        return false;
    };
    let Some(def) = station.crew.iter().find(|member| member.name == name) else {
        warn!("no crew member named '{name}' to deliver produce");
        return false;
    };
    // Reserved before anyone is sent, so a courier never walks over with
    // something that will not fit. Recalling can still fail after this; the
    // claim then lapses at the end of the frame.
    let keys: Vec<_> = items
        .iter()
        .map(|kind| Some(StackKey::Produce(Produce(*kind, CropQuality::Good))))
        .collect();
    if mail.reserve(&keys, owed).is_none() {
        return false;
    }
    let Some(courier) = crate::crew::recall_or_spawn_crew_member(commands, residents, def, 0.0)
    else {
        return false;
    };
    commands.entity(courier).insert((
        Parcel {
            items: keys,
            contents: describe(catalog, &items),
        },
        ProduceDelivery { items },
        CrewRoute::to(spot),
    ));
    true
}

/// Builds a balanced, unthemed haul across the whole catalog — what an
/// impersonal Cargo-funded crate buys, as opposed to one of Botanist Ivy's
/// own fixed-composition packs. Favors the least-stocked physical specimens
/// in the lab, so a large catalog cannot be starved of one dependency
/// through bad luck, while consumed ingredients naturally rise back to the
/// front of the queue. Ties remain random.
pub fn balanced_crate(
    catalog: &ProduceCatalog,
    present: impl IntoIterator<Item = ProduceId>,
    rng: &mut impl Rng,
) -> Vec<ProduceId> {
    let count = rng.random_range(catalog.items_per_delivery.0..=catalog.items_per_delivery.1);
    balanced_delivery_items(catalog, present, count, rng)
}

/// Posts the delivery once she reaches the mailbox, then sends her out.
///
/// No hand-off: she posts it and goes, so collecting produce never competes
/// with a crew member waiting on an order. Its space was reserved when she was
/// sent, and moves from her [`Parcel`] to the box in the same flush.
fn unload_produce(
    mut commands: Commands,
    // Still needed, but only to name the haul over the radio — the items
    // themselves are dressed from the catalog on each end.
    catalog: Option<Res<ProduceCatalog>>,
    mut radio: ResMut<RadioLog>,
    mail: Mail,
    mut couriers: Query<(
        Entity,
        &CrewMember,
        &ProduceDelivery,
        &mut CrewRoute,
        &Transform,
    )>,
) {
    let Some(catalog) = catalog else {
        return;
    };

    for (entity, member, delivery, mut route, at) in &mut couriers {
        if route.phase != CrewPhase::Waiting {
            continue;
        }

        // No mailbox left to post into: she leaves it at her feet.
        let target = mail.delivery_target();
        for kind in &delivery.items {
            let item = spawn_produce(
                &mut commands,
                Produce(*kind, CropQuality::Good),
                at.translation,
            );
            if let Some((mailbox, box_at)) = target {
                crate::mailbox::put_in(&mut commands, item, mailbox, box_at);
            }
        }

        radio.push(
            RadioEntry::new(
                channel_for(&member.role),
                format!(
                    "Posted {} in your mailbox. Grinder's all yours.",
                    describe(&catalog, &delivery.items)
                ),
            )
            .speaker(&member.name)
            .positive(),
        );
        info!("{} delivered {} produce", member.name, delivery.items.len());

        commands
            .entity(entity)
            .remove::<(ProduceDelivery, Parcel)>();
        route.leave();
    }
}

/// "3 Poppy and 2 Aloe" — what she says she brought.
fn describe(catalog: &ProduceCatalog, items: &[ProduceId]) -> String {
    let mut parts = Vec::new();
    for kind in catalog.iter() {
        let count = items.iter().filter(|id| **id == kind.id).count();
        if count > 0 {
            parts.push(format!("{count} {}", kind.name));
        }
    }
    match parts.len() {
        0 => "nothing".to_string(),
        1 => parts.remove(0),
        _ => {
            let last = parts.pop().expect("checked non-empty");
            format!("{} and {last}", parts.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crew::CrewDef;
    use chem_sim::ChemData;

    fn config() -> ProduceConfig {
        ron::from_str(include_str!("../../assets/data/station.produce.ron"))
            .expect("produce data should parse")
    }

    fn chemistry() -> ChemData {
        ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    #[test]
    fn every_produce_yield_names_a_real_reagent() {
        // A typo here would drop the yield silently at load and leave the
        // grinder quietly producing less than the data says.
        let data = chemistry();
        for def in &config().kinds {
            assert!(!def.yields.is_empty(), "{} yields nothing", def.id);
            for (key, amount) in &def.yields {
                assert!(
                    data.reagents.id_of(key).is_some(),
                    "produce '{}' yields unknown reagent '{key}'",
                    def.id
                );
                assert!(amount.is_positive(), "{} yields {key} at {amount}", def.id);
            }
        }
    }

    #[test]
    fn every_pack_item_names_a_real_produce() {
        // A typo here would silently shrink a pack's contents at load — the
        // shop would list one thing and deliver less, with no error anywhere.
        let config = config();
        let known: std::collections::HashSet<&str> =
            config.kinds.iter().map(|def| def.id.as_str()).collect();
        assert!(
            !config.packs.is_empty(),
            "station.produce.ron sells no packs"
        );
        for pack in &config.packs {
            assert!(!pack.items.is_empty(), "pack '{}' is empty", pack.id);
            assert!(pack.cost > 0, "pack '{}' costs nothing", pack.id);
            for (key, count) in &pack.items {
                assert!(
                    known.contains(key.as_str()),
                    "pack '{}' names unknown produce '{key}'",
                    pack.id
                );
                assert!(*count > 0, "pack '{}' names {key} at 0 count", pack.id);
            }
        }
    }

    #[test]
    fn a_resolved_pack_expands_to_the_declared_item_counts() {
        let data = chemistry();
        let catalog = ProduceCatalog::from_config(&config(), &data.reagents);
        let pack = catalog
            .pack(ProducePackId(0))
            .expect("the first authored pack should resolve");
        let expanded = pack.expand_items();
        let declared_total: u32 = pack.items.iter().map(|(_, count)| count).sum();
        assert_eq!(expanded.len(), declared_total as usize);
    }

    #[test]
    fn repeated_hauls_evenly_cover_the_external_source_catalog() {
        let data = chemistry();
        let catalog = ProduceCatalog::from_config(&config(), &data.reagents);
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        let items = balanced_delivery_items(
            &catalog,
            std::iter::empty(),
            (catalog.kinds.len() * 2) as u32,
            &mut rng,
        );
        let mut counts = vec![0_u32; catalog.kinds.len()];
        for item in items {
            counts[item.index()] += 1;
        }

        assert_eq!(counts.iter().copied().min(), counts.iter().copied().max());
    }

    #[test]
    fn deliveries_replace_consumed_sources_before_piling_up_more_stock() {
        let data = chemistry();
        let catalog = ProduceCatalog::from_config(&config(), &data.reagents);
        let overstocked = catalog.kinds[0].id;
        let mut rng = rand::rngs::StdRng::seed_from_u64(11);
        let next =
            balanced_delivery_items(&catalog, std::iter::repeat_n(overstocked, 4), 1, &mut rng);

        assert_ne!(next, vec![overstocked]);
    }

    #[test]
    fn every_kind_grinds_dirty() {
        // The grinder exists to be fast and impure. A single-reagent yield
        // would be deliverable straight out of the machine and would make the
        // Mixing Chamber pointless for that chemical.
        for def in &config().kinds {
            assert!(
                def.yields.len() > 1,
                "'{}' grinds to a single reagent, so its output needs no cleaning",
                def.id
            );
        }
    }

    #[test]
    fn koibeans_are_the_physical_source_of_carpotoxin() {
        let config = config();
        let koibean = config
            .kinds
            .iter()
            .find(|kind| kind.id == "koibean")
            .expect("the Rezadone branch needs a deliverable Koibean source");

        assert!(koibean
            .yields
            .iter()
            .any(|(reagent, amount)| reagent == "carpotoxin" && *amount >= Units::whole(12)));
        assert!(koibean
            .yields
            .iter()
            .any(|(reagent, _)| reagent == "plant_fibre"));
    }

    #[test]
    fn rare_botany_supplies_both_regenerative_jelly_inputs_dirty() {
        let config = config();
        for (produce, reagent) in [("ambrosia_deus", "omnizine"), ("glowshroom", "slime_jelly")] {
            let kind = config
                .kinds
                .iter()
                .find(|kind| kind.id == produce)
                .unwrap_or_else(|| panic!("missing {produce} source"));
            assert!(kind.yields.iter().any(|(key, _)| key == reagent));
            assert!(kind.yields.iter().any(|(key, _)| key == "plant_fibre"));
        }
    }

    #[test]
    fn tobacco_is_a_dirty_botanical_source_of_nicotine() {
        let config = config();
        let tobacco = config
            .kinds
            .iter()
            .find(|kind| kind.id == "tobacco")
            .expect("the Nicotine branch needs a deliverable Tobacco source");

        assert!(tobacco
            .yields
            .iter()
            .any(|(reagent, amount)| reagent == "nicotine" && *amount >= Units::whole(10)));
        assert!(tobacco
            .yields
            .iter()
            .any(|(reagent, _)| reagent == "plant_fibre"));
    }

    #[test]
    fn coffee_cherries_are_a_dirty_botanical_source_for_pump_up() {
        let config = config();
        let cherries = config
            .kinds
            .iter()
            .find(|kind| kind.id == "coffee_cherries")
            .expect("the Pump-Up branch needs a deliverable Coffee source");

        assert!(cherries
            .yields
            .iter()
            .any(|(reagent, amount)| reagent == "coffee" && *amount >= Units::whole(12)));
        assert!(cherries
            .yields
            .iter()
            .any(|(reagent, _)| reagent == "plant_fibre"));
    }

    #[test]
    fn psychedelic_mushrooms_are_a_dirty_source_of_slow_hallucinogen() {
        let config = config();
        let mushroom = config
            .kinds
            .iter()
            .find(|kind| kind.id == "psychedelic_mushroom")
            .expect("the narcotics table needs a deliverable Mushroom Hallucinogen source");

        assert!(mushroom
            .yields
            .iter()
            .any(|(reagent, amount)| reagent == "mushroom_hallucinogen"
                && *amount >= Units::whole(10)));
        assert!(mushroom
            .yields
            .iter()
            .any(|(reagent, _)| reagent == "plant_fibre"));
    }

    #[test]
    fn fermentation_culture_supplies_both_external_maintenance_inputs_dirty() {
        let config = config();
        let culture = config
            .kinds
            .iter()
            .find(|kind| kind.id == "fermentation_culture")
            .expect("the maintenance ladder needs Tea and Universal Enzyme");

        for reagent in ["tea", "universal_enzyme", "plant_fibre"] {
            assert!(
                culture.yields.iter().any(|(key, _)| key == reagent),
                "fermentation culture does not yield {reagent}"
            );
        }
    }

    #[test]
    fn kronkus_fruit_is_a_dirty_physical_source_for_kronkaine() {
        let config = config();
        let fruit = config
            .kinds
            .iter()
            .find(|kind| kind.id == "kronkus_fruit")
            .expect("the Kronkaine branch needs a deliverable Kronkus source");

        assert!(fruit
            .yields
            .iter()
            .any(|(reagent, amount)| reagent == "kronkus_extract" && *amount >= Units::whole(15)));
        assert!(fruit
            .yields
            .iter()
            .any(|(reagent, _)| reagent == "plant_fibre"));
    }

    #[test]
    fn specialist_poison_plants_supply_amanitin_and_curare_dirty() {
        let config = config();
        for (produce, reagent) in [("destroying_angel", "amanitin"), ("curare_vine", "curare")] {
            let kind = config
                .kinds
                .iter()
                .find(|kind| kind.id == produce)
                .unwrap_or_else(|| panic!("missing {produce} source"));
            assert!(kind
                .yields
                .iter()
                .any(|(key, amount)| key == reagent && *amount >= Units::whole(10)));
            assert!(kind.yields.iter().any(|(key, _)| key == "plant_fibre"));
        }
    }

    #[test]
    fn toxic_botany_and_pufferfish_supply_their_specialist_toxins_dirty() {
        let config = config();
        let berries = config
            .kinds
            .iter()
            .find(|kind| kind.id == "death_berries")
            .expect("Tirizene needs a Death Berry source");
        assert!(berries
            .yields
            .iter()
            .any(|(key, amount)| key == "tirizene" && *amount >= Units::whole(12)));
        assert!(berries
            .yields
            .iter()
            .any(|(key, amount)| key == "coniine" && *amount >= Units::whole(10)));
        assert!(berries.yields.iter().any(|(key, _)| key == "plant_fibre"));

        for (produce, reagent) in [("fly_amanita", "amatoxin"), ("omega_weed", "histamine")] {
            let kind = config
                .kinds
                .iter()
                .find(|kind| kind.id == produce)
                .unwrap_or_else(|| panic!("missing {produce} source"));
            assert!(kind
                .yields
                .iter()
                .any(|(key, amount)| key == reagent && *amount >= Units::whole(10)));
            assert!(kind.yields.iter().any(|(key, _)| key == "plant_fibre"));
        }

        for (produce, reagent) in [
            ("bungo_fruit", "bungotoxin"),
            ("giant_spider_venom_sac", "venom"),
        ] {
            let kind = config
                .kinds
                .iter()
                .find(|kind| kind.id == produce)
                .unwrap_or_else(|| panic!("missing {produce} source"));
            assert!(kind
                .yields
                .iter()
                .any(|(key, amount)| key == reagent && *amount >= Units::whole(10)));
            assert!(kind.yields.len() >= 2, "{produce} should grind dirty");
        }

        let fish = config
            .kinds
            .iter()
            .find(|kind| kind.id == "toxic_pufferfish")
            .expect("Tetrodotoxin needs a Toxic Pufferfish source");
        assert!(fish
            .yields
            .iter()
            .any(|(key, amount)| key == "tetrodotoxin" && *amount >= Units::whole(10)));
        assert!(fish.yields.iter().any(|(key, _)| key == "saltwater"));
    }

    #[test]
    fn the_courier_is_someone_on_the_crew_roster() {
        // The delivery is skipped with a warning if she is missing, which
        // would look like the grinder simply never getting any supply.
        let config = config();
        let roster: Vec<CrewDef> =
            ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
        assert!(
            roster.iter().any(|member| member.name == config.courier),
            "no crew member named '{}' to deliver produce",
            config.courier
        );
    }
}
