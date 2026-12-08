//! Real container stock and the packager's moving product. Authored machine
//! bodies provide the shelves, docks and glass lines these visuals sit inside.
use crate::containers::{Container, ContainerKind, InSlot, InSlotB, InSlotC};
use crate::machines::{
    authorized_machine_actor, slotted_container, slotted_container_b, Buffer, ContainerSlot,
    ContainerSlotB, Filling, Machine, MachineKind, FILL_SECONDS,
};
use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::FromClient;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const CATALOG_RON: &str = include_str!("../../assets/data/lab.packager.ron");

static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| ron::from_str(CATALOG_RON).expect("valid packager catalogue"));

/// Every form the packager can fill. Each one draws on its own stock.
pub const FORMS: [ContainerKind; 10] = [
    ContainerKind::Pill,
    ContainerKind::Bottle,
    ContainerKind::Syringe,
    ContainerKind::Patch,
    ContainerKind::BulkContainer,
    ContainerKind::SprayBottle,
    ContainerKind::ChemicalCharge5,
    ContainerKind::ChemicalCharge10,
    ContainerKind::ChemicalCharge20,
    ContainerKind::SmokeProjector,
];

#[derive(Deserialize)]
struct Catalog {
    starting_stock: Vec<(ContainerKind, u32)>,
    prices: Vec<(ContainerKind, u32)>,
}

/// How many digits a carton's typed count can have.
pub const MAX_CARTON_DIGITS: usize = 2;
/// The most empties one carton can be ordered with: whatever the restock
/// field can hold, and the authority refuses more.
pub const MAX_CARTON: u32 = 10u32.pow(MAX_CARTON_DIGITS as u32) - 1;

/// Credits for one empty `form`, before the seller's standing; `None` for a
/// form nobody sells.
pub fn unit_price(form: ContainerKind) -> Option<u32> {
    CATALOG
        .prices
        .iter()
        .find_map(|(kind, price)| (*kind == form).then_some(*price))
}

/// Empty containers waiting in the packager, by form. Saved and replicated
/// with the machine; the cabinets beside it only draw this number.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContainerStock(pub Vec<(ContainerKind, u32)>);

impl ContainerStock {
    /// What a new lab's packager holds, from `lab.packager.ron`.
    pub fn starting() -> Self {
        Self(CATALOG.starting_stock.clone())
    }

    /// Puts `count` empty `kind` on the shelves.
    pub fn add(&mut self, kind: ContainerKind, count: u32) {
        match self.0.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n = n.saturating_add(count),
            None => self.0.push((kind, count)),
        }
    }

    pub fn count(&self, kind: ContainerKind) -> u32 {
        self.0
            .iter()
            .find_map(|(k, n)| (*k == kind).then_some(*n))
            .unwrap_or(0)
    }

    /// Uses one empty `kind`, or refuses when there is none.
    pub fn take(&mut self, kind: ContainerKind) -> bool {
        match self.0.iter_mut().find(|(k, n)| *k == kind && *n > 0) {
            Some((_, n)) => {
                *n -= 1;
                true
            }
            None => false,
        }
    }
}

/// The holder a stocked machine's displayed containers are children of,
/// rebuilt only when the replicated count changes. Each shelf shows one
/// kind, so an empty shelf is the low-stock cue.
#[derive(Component)]
pub(crate) struct StockShelves(Entity);

/// Shelf units inside a machine's collider, with what each shelf holds from
/// the top down. A kind on several shelves fills them in that order.
struct Shelving {
    collider: Vec3,
    unit: Vec3,
    xs: &'static [f32],
    shelves: &'static [&'static [ContainerKind]],
}

impl Shelving {
    fn pitch(&self, unit: usize) -> f32 {
        (self.unit.y - 0.05) / self.shelves[unit].len() as f32
    }

    /// Shelf `k`'s surface, counted up from the bottom (`k == len` is the top board).
    fn surface(&self, unit: usize, k: usize) -> f32 {
        -self.collider.y * 0.5 + 0.05 + k as f32 * self.pitch(unit)
    }

    /// Gap-to-gap spacing of one kind along a shelf, and how many fit a row.
    // ponytail: one row per shelf, so stock past a row reads as "full"; add rows
    // behind if bigger cartons make the difference matter.
    fn row(&self, kind: ContainerKind) -> (f32, u32) {
        let pitch = (2.0 * kind.dimensions().0).max(0.03) + 0.015;
        (pitch, ((self.unit.x - 0.06) / pitch) as u32)
    }

    /// Every standing spot, top shelf first, as an offset from the machine
    /// root: the container's centre, resting on the shelf.
    fn spots(&self) -> Vec<(ContainerKind, Vec3)> {
        let mut spots = Vec::new();
        for (unit, kinds) in self.shelves.iter().enumerate() {
            for (from_top, kind) in kinds.iter().copied().enumerate() {
                let (pitch, fits) = self.row(kind);
                let x0 = self.xs[unit] - self.unit.x * 0.5 + 0.03;
                let y = self.surface(unit, kinds.len() - 1 - from_top)
                    + crate::containers::display_lift(kind);
                let z = -self.collider.z * 0.5 + self.unit.z * 0.55;
                for n in 0..fits {
                    spots.push((kind, Vec3::new(x0 + pitch * (n as f32 + 0.5), y, z)));
                }
            }
        }
        spots
    }
}

/// A glass-front cabinet each side of the packager model.
const PACKAGER_SHELVES: Shelving = Shelving {
    collider: crate::lab::PACKAGER,
    unit: Vec3::new(0.8, 1.6, 0.45),
    xs: &[-1.225, 1.225],
    shelves: &[
        &[
            ContainerKind::Pill,
            ContainerKind::Bottle,
            ContainerKind::Syringe,
            ContainerKind::Patch,
            ContainerKind::BulkContainer,
        ],
        &[
            ContainerKind::SprayBottle,
            ContainerKind::ChemicalCharge5,
            ContainerKind::ChemicalCharge10,
            ContainerKind::ChemicalCharge20,
            ContainerKind::SmokeProjector,
        ],
    ],
};

/// One open unit: beakers above, large beakers below.
const RACK_SHELVES: Shelving = Shelving {
    collider: crate::lab::RACK,
    unit: Vec3::new(1.5, 1.85, 0.45),
    xs: &[0.0],
    shelves: &[&[
        ContainerKind::Beaker,
        ContainerKind::Beaker,
        ContainerKind::LargeBeaker,
        ContainerKind::LargeBeaker,
    ]],
};

/// Where real beakers stand on a glassware rack rooted at `rack`, top shelf
/// first. Only beakers and large beakers have spots.
pub(crate) fn rack_slots(rack: &Transform) -> Vec<(ContainerKind, Vec3)> {
    RACK_SHELVES
        .spots()
        .into_iter()
        .map(|(kind, at)| (kind, rack.transform_point(at)))
        .collect()
}

fn shelving(kind: MachineKind) -> Option<&'static Shelving> {
    match kind {
        MachineKind::Packager => Some(&PACKAGER_SHELVES),
        MachineKind::GlasswareRack => Some(&RACK_SHELVES),
        _ => None,
    }
}

/// The packager's authored shelves show its real stock. The rack's beakers
/// are real items, not drawn here. Only the stock holder is rebuilt.
pub(crate) fn dress_stock_cabinets(
    mut commands: Commands,
    assets: Option<Res<crate::containers::ContainerAssets>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    shelved: Query<
        (
            Entity,
            &crate::machines::Machine,
            Option<Ref<ContainerStock>>,
            Option<&StockShelves>,
        ),
        With<crate::lab::MachineDressed>,
    >,
) {
    let (Some(assets), Some(mut meshes)) = (assets, meshes) else {
        return;
    };
    for (machine, state, stock, shelves) in &shelved {
        let Some(layout) = shelving(state.kind) else {
            continue;
        };
        let changed = stock.as_ref().is_some_and(|stock| stock.is_changed());
        let shelves = match shelves {
            Some(_) if !changed => continue,
            Some(shelves) => {
                commands.entity(shelves.0).despawn_children();
                shelves.0
            }
            None => {
                let shelves = commands
                    .spawn((
                        Transform::default(),
                        Visibility::Inherited,
                        ChildOf(machine),
                    ))
                    .id();
                commands.entity(machine).insert(StockShelves(shelves));
                shelves
            }
        };
        let Some(stock) = stock else {
            continue;
        };
        for kind in FORMS {
            let spots = layout.spots().into_iter().filter(|(k, _)| *k == kind);
            for (_, at) in spots.take(stock.count(kind) as usize) {
                crate::containers::spawn_display_model(
                    &mut commands,
                    &assets,
                    &mut meshes,
                    kind,
                    shelves,
                    Transform::from_translation(at),
                );
            }
        }
    }
}

/// The packager between its cabinets, drawn in floor-origin model space: a
/// counter with a beaker stage, the glass vessel it packages from, and a
/// glass bay where the chosen form stands and fills. Glass lines between
/// them carry the product whenever it moves.
const COUNTER: f32 = 1.04;
const STAGE: Vec3 = Vec3::new(-0.45, COUNTER, 0.12);
/// Floor centre of the vessel; its radius and height.
const VESSEL: Vec3 = Vec3::new(-0.05, COUNTER + 0.1, -0.14);
const VESSEL_SIZE: Vec2 = Vec2::new(0.13, 0.42);
/// Where the form stands in the bay; and the bay's size.
const BAY: Vec3 = Vec3::new(0.4, COUNTER + 0.02, 0.06);
const BAY_SIZE: Vec3 = Vec3::new(0.46, 0.42, 0.5);
const NOZZLE_TIP: f32 = COUNTER + 0.34;
/// How long the beaker line shows after a pour.
const POUR_SHOWN: f32 = 0.8;

/// Where the loaded beaker stands, for the machine's container slot.
pub(crate) const BEAKER_STAGE: Vec3 = Vec3::new(STAGE.x, COUNTER + 0.02 + 0.065, STAGE.z);
pub(crate) const NEXT_BEAKER_STAGE: Vec3 = Vec3::new(-0.65, COUNTER + 0.014 + 0.065, 0.23);
pub(crate) const OUTPUT_STAGE: Vec3 = Vec3::new(BAY.x, BAY.y + 0.065, BAY.z);

/// The input socket was authored for a small beaker. Other vessel origins
/// need this height adjustment to keep their bottoms on the same dock.
pub(crate) fn input_adjustment(kind: ContainerKind) -> Vec3 {
    Vec3::Y * (crate::containers::display_lift(kind) - 0.065)
}

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub(crate) struct UseStagedBeaker {
    #[entities]
    pub machine: Entity,
    #[entities]
    pub staged: Entity,
    #[entities]
    pub current: Option<Entity>,
    pub turn: u64,
}

pub(super) fn use_staged_beaker(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<UseStagedBeaker>>,
    packagers: Query<(&Machine, &Transform, &ContainerSlot, &ContainerSlotB)>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    bodies: Query<&crate::body::Body>,
    blood: Query<&crate::body::Bloodstream>,
    slotted: Query<(Entity, &InSlot)>,
    staging: Query<(Entity, &InSlotB)>,
    vessels: Query<&Container>,
) {
    let mut moved = std::collections::HashSet::new();
    for request in requests.read() {
        let station = request.machine;
        let Ok((machine, at, active, next)) = packagers.get(station) else {
            continue;
        };
        let Some(actor) = authorized_machine_actor(
            request.client_id,
            request.turn,
            Some(machine),
            &[MachineKind::Packager],
            &chemists,
            &bodies,
            &blood,
        ) else {
            continue;
        };
        if slotted_container_b(station, &staging) != Some(request.staged)
            || slotted_container(station, &slotted) != request.current
        {
            continue;
        }
        let Ok(vessel) = vessels.get(request.staged) else {
            continue;
        };
        let current = request
            .current
            .and_then(|item| vessels.get(item).ok().map(|vessel| (item, vessel.kind)));
        if (request.current.is_some() && current.is_none()) || !moved.insert(station) {
            continue;
        }
        commands.entity(request.staged).remove::<InSlotB>().insert((
            InSlot(station),
            Transform::from_translation(
                at.translation + active.offset + input_adjustment(vessel.kind),
            ),
        ));
        if let Some((item, kind)) = current {
            commands.entity(item).remove::<InSlot>().insert((
                InSlotB(station),
                Transform::from_translation(at.translation + next.offset + input_adjustment(kind)),
            ));
        }
        crate::coop_signals::container_moved(
            &mut commands,
            station,
            actor,
            vessel.kind,
            crate::coop_signals::ContainerMove::Advanced,
        );
    }
}

/// Advances every fill on this end; see [`Filling`].
pub(crate) fn tick_fills(time: Res<Time>, mut fills: Query<&mut Filling>) {
    for mut filling in &mut fills {
        filling.bypass_change_detection().elapsed += time.delta_secs();
    }
}

/// A packager's moving parts, built once by [`show_packagers`].
#[derive(Component)]
pub(crate) struct PackagerParts {
    cylinder: Handle<Mesh>,
    liquid: Handle<StandardMaterial>,
    vessel: Entity,
    pour: Vec<Entity>,
    fill: Vec<Entity>,
    stream: Entity,
    bay: Entity,
    bay_liquid: Option<Entity>,
    shown: Option<ContainerKind>,
    volume: Option<f32>,
    pouring: f32,
}

/// Builds each packager's body, then shows its product: the vessel's level,
/// the form chosen at the panel standing in the bay, and the vessel draining
/// into that form while it fills.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn show_packagers(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    assets: Option<Res<crate::containers::ContainerAssets>>,
    draft: Option<Res<crate::ui::packager::PackagingDraft>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut packagers: Query<
        (
            Entity,
            &crate::machines::Machine,
            &Buffer,
            &ContainerStock,
            Option<&Filling>,
            Option<&mut PackagerParts>,
        ),
        With<crate::lab::MachineDressed>,
    >,
    mut placed: Query<(&mut Transform, &mut Visibility), Without<crate::machines::Machine>>,
    output: Query<&InSlotC>,
) {
    let (Some(db), Some(assets), Some(mut meshes), Some(mut materials)) =
        (db, assets, meshes, materials)
    else {
        return;
    };
    for (machine, state, vessel, stock, filling, parts) in &mut packagers {
        if state.kind != MachineKind::Packager {
            continue;
        }
        let Some(mut parts) = parts else {
            let parts = build_packager(&mut commands, &mut meshes, &mut materials, machine);
            commands.entity(machine).insert(parts);
            continue;
        };
        let volume = vessel.0.total_volume().as_f32();
        if !vessel.0.is_empty() {
            if let Some(mut material) = materials.get_mut(&parts.liquid) {
                let [r, g, b] = vessel.0.color(&db.reagents);
                material.base_color = Color::srgb(r, g, b);
            }
        }
        if parts.volume.is_some_and(|before| before != volume) && filling.is_none() {
            parts.pouring = POUR_SHOWN;
        }
        parts.volume = Some(volume);
        parts.pouring = (parts.pouring - time.delta_secs()).max(0.0);

        // The fill drains the vessel into the form as it runs; the real
        // pour happens when it ends.
        let progress = filling.map_or(0.0, |f| (f.elapsed / FILL_SECONDS).clamp(0.0, 1.0));
        let portion = filling.map_or(0.0, |f| volume.min(f.kind.capacity().as_f32()));
        let in_vessel = volume - progress * portion;
        let shown = filling.map(|f| f.kind).or_else(|| {
            if output.iter().any(|slot| slot.0 == machine) {
                return None;
            }
            draft
                .as_ref()
                .filter(|d| d.machine == Some(machine) && stock.count(d.kind) > 0)
                .map(|d| d.kind)
        });

        if parts.shown != shown {
            parts.shown = shown;
            commands.entity(parts.bay).despawn_children();
            parts.bay_liquid = shown.and_then(|kind| {
                crate::containers::spawn_display_model(
                    &mut commands,
                    &assets,
                    &mut meshes,
                    kind,
                    parts.bay,
                    Transform::from_xyz(0.0, crate::containers::display_lift(kind), 0.0),
                );
                crate::containers::is_glassware(kind).then(|| {
                    commands
                        .spawn((
                            Mesh3d(parts.cylinder.clone()),
                            MeshMaterial3d(parts.liquid.clone()),
                            Transform::default(),
                            Visibility::Hidden,
                            ChildOf(parts.bay),
                        ))
                        .id()
                })
            });
        }

        let capacity = vessel.0.max_volume().as_f32().max(1.0);
        let level = (in_vessel / capacity).clamp(0.0, 1.0);
        if let Ok((mut transform, mut visible)) = placed.get_mut(parts.vessel) {
            let height = (VESSEL_SIZE.y * 0.96 * level).max(0.001);
            let radius = VESSEL_SIZE.x * 0.94;
            transform.translation = VESSEL + Vec3::Y * (0.01 + height * 0.5);
            transform.scale = Vec3::new(radius, height, radius);
            *visible = visibility(level > 0.0);
        }
        if let (Some(liquid), Some(kind)) = (parts.bay_liquid, shown) {
            if let Ok((mut transform, mut visible)) = placed.get_mut(liquid) {
                let fill = progress * portion / kind.capacity().as_f32();
                let (radius, height, center) = crate::containers::liquid_geometry(kind);
                transform.translation.y =
                    crate::containers::display_lift(kind) + center - (1.0 - fill) * height * 0.5;
                transform.scale = Vec3::new(radius, (height * fill).max(0.001), radius);
                *visible = visibility(fill > 0.0);
            }
        }
        let flowing = filling.is_some() && progress < 1.0 && portion > 0.0;
        for (line, on) in [(&parts.pour, parts.pouring > 0.0), (&parts.fill, flowing)] {
            for part in line {
                if let Ok((_, mut visible)) = placed.get_mut(*part) {
                    *visible = visibility(on);
                }
            }
        }
        if let Ok((mut transform, mut visible)) = placed.get_mut(parts.stream) {
            let top = BAY.y + shown.map_or(0.0, |kind| kind.dimensions().1);
            *transform = crate::bench::beam(
                Vec3::new(BAY.x, NOZZLE_TIP, BAY.z),
                Vec3::new(BAY.x, top, BAY.z),
                0.006,
            );
            *visible = visibility(flowing);
        }
    }
}

fn visibility(on: bool) -> Visibility {
    if on {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    }
}

/// Moving product inside the authored body. Both use the same floor origin;
/// the fixed glass lines are exported by tools/build_lab_equipment.py.
fn build_packager(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    machine: Entity,
) -> PackagerParts {
    let liquid = materials.add(StandardMaterial {
        base_color: Color::srgb(0.5, 0.5, 0.5),
        perceptual_roughness: 0.25,
        ..default()
    });
    let cylinder = meshes.add(Cylinder::new(1.0, 1.0));
    let body = commands
        .spawn((
            Transform::from_translation(Vec3::NEG_Y * crate::lab::PACKAGER.y * 0.5),
            Visibility::Inherited,
            ChildOf(machine),
        ))
        .id();
    commands.spawn((
        Name::new("Packager staging pad"),
        Mesh3d(meshes.add(Cuboid::new(0.17, 0.014, 0.19))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.23, 0.32, 0.37),
            perceptual_roughness: 0.65,
            ..default()
        })),
        Transform::from_translation(NEXT_BEAKER_STAGE - Vec3::Y * (0.065 + 0.007)),
        ChildOf(body),
    ));
    let mut product = |at: Transform| {
        commands
            .spawn((
                Mesh3d(cylinder.clone()),
                MeshMaterial3d(liquid.clone()),
                at,
                Visibility::Hidden,
                ChildOf(body),
            ))
            .id()
    };
    let vessel = product(Transform::default());
    let stream = product(Transform::default());
    let mut line = |points: &[Vec3]| {
        points
            .windows(2)
            .map(|pair| product(crate::bench::beam(pair[0], pair[1], 0.01)))
            .collect()
    };
    let vessel_top = VESSEL.y + VESSEL_SIZE.y + 0.03;
    let pour = line(&[
        STAGE + Vec3::Y * 0.1,
        Vec3::new(STAGE.x, 1.66, STAGE.z),
        Vec3::new(STAGE.x, 1.66, VESSEL.z),
        Vec3::new(VESSEL.x - 0.06, 1.66, VESSEL.z),
        Vec3::new(VESSEL.x - 0.06, vessel_top, VESSEL.z),
    ]);
    let fill = line(&[
        Vec3::new(VESSEL.x + 0.06, vessel_top, VESSEL.z),
        Vec3::new(VESSEL.x + 0.06, 1.62, VESSEL.z),
        Vec3::new(BAY.x, 1.62, VESSEL.z),
        Vec3::new(BAY.x, 1.62, BAY.z),
        Vec3::new(BAY.x, COUNTER + BAY_SIZE.y + 0.03, BAY.z),
    ]);
    let bay = commands
        .spawn((
            Transform::from_translation(BAY),
            Visibility::Inherited,
            ChildOf(body),
        ))
        .id();
    // The hood and shelf decks shade small forms. Short-range task lights
    // illuminate the real stock and output without turning the glass opaque.
    for (at, intensity, range) in std::iter::once((
        Vec3::new(BAY.x, COUNTER + BAY_SIZE.y - 0.055, BAY.z + 0.08),
        90.0,
        0.6,
    ))
    .chain(
        PACKAGER_SHELVES
            .xs
            .iter()
            .enumerate()
            .flat_map(|(unit, x)| {
                (1..=PACKAGER_SHELVES.shelves[unit].len()).map(move |k| {
                    (
                        Vec3::new(
                            *x,
                            PACKAGER_SHELVES.surface(unit, k) + crate::lab::PACKAGER.y * 0.5
                                - 0.035,
                            -crate::lab::PACKAGER.z * 0.5 + PACKAGER_SHELVES.unit.z - 0.10,
                        ),
                        12.0,
                        0.4,
                    )
                })
            }),
    ) {
        commands.spawn((
            PointLight {
                color: Color::srgb(0.82, 0.94, 1.0),
                intensity,
                range,
                radius: 0.025,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_translation(at),
            ChildOf(body),
        ));
    }
    PackagerParts {
        cylinder,
        liquid,
        vessel,
        pour,
        fill,
        stream,
        bay,
        bay_liquid: None,
        shown: None,
        volume: None,
        pouring: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item_bounds(kind: ContainerKind) -> (Vec3, Vec3) {
        if let Some(path) = crate::containers::model_path(kind) {
            crate::lab::asset_checks::load(path).bounds()
        } else {
            let (r, h) = kind.dimensions();
            let half = Vec3::new(r, h * 0.5, r);
            (-half, half)
        }
    }

    #[test]
    fn authored_shelves_support_every_real_container_inside_their_frames() {
        for (layout, file) in [
            (&PACKAGER_SHELVES, "machine_packager.glb"),
            (&RACK_SHELVES, "machine_glassware_rack.glb"),
        ] {
            let model =
                crate::lab::asset_checks::load(&format!("{}/{file}", crate::lab::STATION_KIT));
            let (min, max) = model.bounds();
            assert!(
                min.x >= -layout.collider.x * 0.5 - 0.001
                    && max.x <= layout.collider.x * 0.5 + 0.001
            );
            assert!(min.y >= -0.001 && max.y <= layout.collider.y + 0.001);
            assert!(
                min.z >= -layout.collider.z * 0.5 - 0.001
                    && max.z <= layout.collider.z * 0.5 + 0.001
            );
            for (unit, x) in layout.xs.iter().enumerate() {
                for k in 0..=layout.shelves[unit].len() {
                    let name = format!("shelf_{x:+.3}_{k}");
                    let expected = Vec3::new(
                        *x,
                        layout.surface(unit, k) + layout.collider.y * 0.5,
                        -layout.collider.z * 0.5 + layout.unit.z * 0.55,
                    );
                    assert!(
                        model.nodes[&name].distance(expected) < 0.0001,
                        "{file}/{name}"
                    );
                }
            }
            for (kind, at) in layout.spots() {
                let (min, max) = item_bounds(kind);
                let unit = layout
                    .xs
                    .iter()
                    .position(|x| (at.x - x).abs() < layout.unit.x * 0.5)
                    .unwrap();
                let shelf = (0..layout.shelves[unit].len())
                    .min_by(|a, b| {
                        (layout.surface(unit, *a) - (at.y + min.y))
                            .abs()
                            .total_cmp(&(layout.surface(unit, *b) - (at.y + min.y)).abs())
                    })
                    .unwrap();
                let floor = layout.surface(unit, shelf);
                assert!(
                    (at.y + min.y - floor).abs() < 0.001,
                    "{kind:?} floats or sinks by {}",
                    at.y + min.y - floor
                );
                assert!(
                    at.y + max.y < layout.surface(unit, shelf + 1) - 0.018,
                    "{kind:?} hits the shelf above"
                );
                let x = layout.xs[unit];
                assert!(
                    at.x + min.x >= x - layout.unit.x * 0.5 + 0.032,
                    "{kind:?} hits the left upright"
                );
                assert!(
                    at.x + max.x <= x + layout.unit.x * 0.5 - 0.032,
                    "{kind:?} hits the right upright"
                );
                assert!(
                    at.z + min.z > -layout.collider.z * 0.5 + 0.030,
                    "{kind:?} hits the back"
                );
                assert!(
                    at.z + max.z < -layout.collider.z * 0.5 + layout.unit.z - 0.026,
                    "{kind:?} hits the front"
                );
            }
        }
    }

    #[test]
    fn every_packaged_form_fits_the_authored_filling_bay() {
        let model = crate::lab::asset_checks::load(&format!(
            "{}/machine_packager.glb",
            crate::lab::STATION_KIT
        ));
        assert!(model.nodes["packager_fill"].distance(BAY) < 0.0001);
        assert!(model.nodes["packager_input"].distance(BEAKER_STAGE - Vec3::Y * 0.065) < 0.0001);
        for kind in FORMS {
            let (min, max) = item_bounds(kind);
            let at = BAY + Vec3::Y * crate::containers::display_lift(kind);
            assert!(
                (at.y + min.y - BAY.y).abs() < 0.001,
                "{kind:?} is not on the tray"
            );
            assert!(
                min.x > -BAY_SIZE.x * 0.5 + 0.026 && max.x < BAY_SIZE.x * 0.5 - 0.026,
                "{kind:?} hits a bay jamb"
            );
            assert!(
                min.z > -BAY_SIZE.z * 0.5 + 0.022 && max.z < BAY_SIZE.z * 0.5 - 0.022,
                "{kind:?} hits the glass"
            );
            assert!(
                at.y + max.y < NOZZLE_TIP - 0.01,
                "{kind:?} hits the filling nozzle"
            );
        }
    }

    #[test]
    fn every_shelved_kind_shows_a_row_inside_its_machine() {
        for layout in [&PACKAGER_SHELVES, &RACK_SHELVES] {
            for (unit, x) in layout.xs.iter().enumerate() {
                assert!(x.abs() + layout.unit.x * 0.5 <= layout.collider.x * 0.5);
                assert!(layout.unit.y <= layout.collider.y);
                assert!(layout.unit.z <= layout.collider.z);
                for kind in layout.shelves[unit].iter().copied() {
                    let (pitch, fits) = layout.row(kind);
                    assert!(fits >= 5, "{kind:?} shows only {fits}");
                    assert!(pitch * fits as f32 <= layout.unit.x - 0.06);
                    assert!(kind.dimensions().1 < layout.pitch(unit) - 0.015, "{kind:?}");
                }
            }
            for (_, at) in layout.spots() {
                assert!((at.abs() - layout.collider * 0.5).max_element() <= 0.0);
            }
        }
        // Clear of the packager's own 1.5 m model in the middle.
        assert!(PACKAGER_SHELVES.xs[1] - PACKAGER_SHELVES.unit.x * 0.5 >= 0.75);
        for kind in FORMS {
            assert!(
                PACKAGER_SHELVES.shelves.iter().any(|s| s.contains(&kind)),
                "{kind:?} has no shelf"
            );
        }
    }

    #[test]
    fn starting_stock_is_only_the_basic_forms_and_runs_out() {
        let mut stock = ContainerStock::starting();
        for kind in FORMS {
            let basic = matches!(
                kind,
                ContainerKind::Bottle
                    | ContainerKind::Syringe
                    | ContainerKind::Pill
                    | ContainerKind::BulkContainer
            );
            assert_eq!(stock.count(kind) > 0, basic, "{kind:?}");
        }
        let bottles = stock.count(ContainerKind::Bottle);
        for _ in 0..bottles {
            assert!(stock.take(ContainerKind::Bottle));
        }
        assert!(!stock.take(ContainerKind::Bottle));
        assert!(!stock.take(ContainerKind::SprayBottle));
    }

    #[test]
    fn every_form_is_sold_by_the_carton() {
        for kind in FORMS {
            assert!(unit_price(kind).is_some_and(|p| p > 0), "{kind:?}");
        }
        assert!(unit_price(ContainerKind::Beaker).is_none());
    }
}
