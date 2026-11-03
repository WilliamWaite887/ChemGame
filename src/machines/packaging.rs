//! The packager's stock of empty containers, the packager's own body, and
//! the shelving the packager and the glassware rack are drawn with.
use crate::containers::ContainerKind;
use crate::machines::{Buffer, Filling, MachineKind, FILL_SECONDS};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub const CATALOG_RON: &str = include_str!("../../assets/data/lab.packager.ron");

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
}

/// Empty containers waiting in the packager, by form. Saved and replicated
/// with the machine; the cabinets beside it only draw this number.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContainerStock(pub Vec<(ContainerKind, u32)>);

impl ContainerStock {
    /// What a new lab's packager holds, from `lab.packager.ron`.
    pub fn starting() -> Self {
        let catalog: Catalog = ron::from_str(CATALOG_RON).expect("valid packager catalogue");
        Self(catalog.starting_stock)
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
    glass: bool,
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
                let y = self.surface(unit, kinds.len() - 1 - from_top) + kind.dimensions().1 * 0.5;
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
    glass: true,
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
    glass: false,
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

/// Builds each shelved machine's frame once; the packager's shelves also
/// show its stock. The rack's beakers are real items, not drawn here.
pub(crate) fn dress_stock_cabinets(
    mut commands: Commands,
    assets: Option<Res<crate::containers::ContainerAssets>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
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
    let (Some(assets), Some(mut meshes), Some(mut materials)) = (assets, meshes, materials) else {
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
                let shelves =
                    build_shelving(layout, &mut commands, &mut meshes, &mut materials, machine);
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

/// The shelf units, then the empty holder their contents go under.
fn build_shelving(
    layout: &Shelving,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    machine: Entity,
) -> Entity {
    let frame = materials.add(StandardMaterial {
        base_color: Color::srgb(0.55, 0.58, 0.62),
        metallic: 0.6,
        perceptual_roughness: 0.4,
        ..default()
    });
    let glass = materials.add(StandardMaterial {
        base_color: Color::srgba(0.75, 0.88, 0.95, 0.12),
        alpha_mode: AlphaMode::Blend,
        perceptual_roughness: 0.05,
        ..default()
    });
    let mut panel = |size: Vec3, at: Vec3, material: &Handle<StandardMaterial>| {
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::from_size(size))),
            MeshMaterial3d(material.clone()),
            Transform::from_translation(at),
            ChildOf(machine),
        ));
    };
    let (w, h, d) = (layout.unit.x, layout.unit.y, layout.unit.z);
    let back = -layout.collider.z * 0.5;
    let (mid, depth) = (-layout.collider.y * 0.5 + h * 0.5, back + d * 0.5);
    for (unit, x) in layout.xs.iter().copied().enumerate() {
        panel(
            Vec3::new(w, h, 0.02),
            Vec3::new(x, mid, back + 0.01),
            &frame,
        );
        for side in [-1.0, 1.0] {
            let at = Vec3::new(x + side * (w * 0.5 - 0.01), mid, depth);
            panel(Vec3::new(0.02, h, d), at, &frame);
        }
        for k in 0..=layout.shelves[unit].len() {
            let at = Vec3::new(x, layout.surface(unit, k) - 0.0075, depth);
            panel(Vec3::new(w, 0.015, d), at, &frame);
        }
        if layout.glass {
            panel(Vec3::new(w, h, 0.008), Vec3::new(x, mid, back + d), &glass);
        }
    }
    commands
        .spawn((
            Transform::default(),
            Visibility::Inherited,
            ChildOf(machine),
        ))
        .id()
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
                    Transform::from_xyz(0.0, kind.dimensions().1 * 0.5, 0.0),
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
                    kind.dimensions().1 * 0.5 + center - (1.0 - fill) * height * 0.5;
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

/// The counter, stage, vessel, bay and the glass lines between them.
fn build_packager(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    machine: Entity,
) -> PackagerParts {
    use crate::bench::beam;
    let mut material = |color: Color, metallic: f32, roughness: f32| {
        materials.add(StandardMaterial {
            base_color: color,
            metallic,
            perceptual_roughness: roughness,
            ..default()
        })
    };
    let steel = material(Color::srgb(0.55, 0.58, 0.62), 0.6, 0.4);
    let casing = material(Color::srgb(0.24, 0.27, 0.31), 0.4, 0.5);
    let ceramic = material(Color::srgb(0.82, 0.85, 0.82), 0.0, 0.4);
    let liquid = material(Color::srgb(0.5, 0.5, 0.5), 0.0, 0.25);
    let glass = materials.add(StandardMaterial {
        base_color: Color::srgba(0.75, 0.88, 0.95, 0.14),
        alpha_mode: AlphaMode::Blend,
        perceptual_roughness: 0.05,
        ..default()
    });
    let light = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        emissive: LinearRgba::rgb(3.0, 3.2, 3.4),
        ..default()
    });
    let cube = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let cylinder = meshes.add(Cylinder::new(1.0, 1.0));

    let body = commands
        .spawn((
            Transform::from_translation(Vec3::NEG_Y * crate::lab::PACKAGER.y * 0.5),
            Visibility::Inherited,
            ChildOf(machine),
        ))
        .id();
    let mut part = |mesh: &Handle<Mesh>, material: &Handle<StandardMaterial>, at: Transform| {
        commands
            .spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                at,
                Visibility::Inherited,
                ChildOf(body),
            ))
            .id()
    };
    let block = |size: Vec3, centre: Vec3| Transform::from_translation(centre).with_scale(size);
    let disc = |radius: f32, height: f32, bottom: Vec3| {
        Transform::from_translation(bottom + Vec3::Y * height * 0.5)
            .with_scale(Vec3::new(radius, height, radius))
    };

    // Cabinet, counter and the board behind it all.
    let base = COUNTER - 0.04;
    part(
        &cube,
        &casing,
        block(
            Vec3::new(1.44, base, 0.7),
            Vec3::new(0.0, base * 0.5, -0.05),
        ),
    );
    part(
        &cube,
        &steel,
        block(
            Vec3::new(1.5, 0.04, 0.76),
            Vec3::new(0.0, COUNTER - 0.02, -0.02),
        ),
    );
    let board = crate::lab::PACKAGER.y - COUNTER;
    part(
        &cube,
        &casing,
        block(
            Vec3::new(1.5, board, 0.04),
            Vec3::new(0.0, COUNTER + board * 0.5, -0.38),
        ),
    );

    // The beaker stage, and the arm whose dip tube reaches into the beaker.
    part(&cylinder, &ceramic, disc(0.09, 0.02, STAGE));
    let arm_top = 1.66;
    let arm = Vec3::new(0.04, arm_top - COUNTER, 0.04);
    part(
        &cube,
        &steel,
        block(arm, Vec3::new(STAGE.x, (arm_top + COUNTER) * 0.5, -0.3)),
    );

    // The vessel on its stand, capped.
    let stand = Vec3::new(VESSEL.x, COUNTER, VESSEL.z);
    part(&cylinder, &steel, disc(0.1, VESSEL.y - COUNTER, stand));
    part(
        &cylinder,
        &glass,
        disc(VESSEL_SIZE.x, VESSEL_SIZE.y, VESSEL),
    );
    let vessel_top = VESSEL + Vec3::Y * VESSEL_SIZE.y;
    part(
        &cylinder,
        &steel,
        disc(VESSEL_SIZE.x + 0.015, 0.03, vessel_top),
    );
    let vessel = part(&cylinder, &liquid, Transform::default());

    // The bay: glass on three sides, a lit steel roof, the stage, the nozzle.
    let (bw, bh, bd) = (BAY_SIZE.x, BAY_SIZE.y, BAY_SIZE.z);
    let at = |dx: f32, y: f32, dz: f32| Vec3::new(BAY.x + dx, y, BAY.z + dz);
    let mid = COUNTER + bh * 0.5;
    part(
        &cube,
        &glass,
        block(Vec3::new(bw, bh, 0.008), at(0.0, mid, bd * 0.5)),
    );
    for side in [-1.0, 1.0] {
        part(
            &cube,
            &glass,
            block(Vec3::new(0.008, bh, bd), at(side * bw * 0.5, mid, 0.0)),
        );
    }
    part(
        &cube,
        &casing,
        block(Vec3::new(bw, bh, 0.02), at(0.0, mid, -bd * 0.5)),
    );
    let roof = Vec3::new(bw + 0.02, 0.03, bd + 0.02);
    part(
        &cube,
        &steel,
        block(roof, at(0.0, COUNTER + bh + 0.015, 0.0)),
    );
    let strip = Vec3::new(bw * 0.7, 0.01, 0.05);
    part(
        &cube,
        &light,
        block(strip, at(0.0, COUNTER + bh - 0.005, bd * 0.3)),
    );
    part(&cylinder, &ceramic, disc(0.1, 0.02, at(0.0, COUNTER, 0.0)));
    part(
        &cylinder,
        &steel,
        disc(0.018, COUNTER + bh - NOZZLE_TIP, at(0.0, NOZZLE_TIP, 0.0)),
    );

    // Glass lines, the product inside shown only while it moves:
    // beaker to vessel, and vessel to bay.
    let mut line = |points: &[Vec3]| {
        let mut flow = Vec::new();
        for pair in points.windows(2) {
            part(&cylinder, &glass, beam(pair[0], pair[1], 0.016));
            flow.push(part(&cylinder, &liquid, beam(pair[0], pair[1], 0.01)));
        }
        flow
    };
    let pour = line(&[
        STAGE + Vec3::Y * 0.1,
        Vec3::new(STAGE.x, arm_top, STAGE.z),
        Vec3::new(STAGE.x, arm_top, VESSEL.z),
        Vec3::new(VESSEL.x - 0.06, arm_top, VESSEL.z),
        Vec3::new(VESSEL.x - 0.06, vessel_top.y + 0.03, VESSEL.z),
    ]);
    let fill = line(&[
        Vec3::new(VESSEL.x + 0.06, vessel_top.y + 0.03, VESSEL.z),
        Vec3::new(VESSEL.x + 0.06, 1.62, VESSEL.z),
        Vec3::new(BAY.x, 1.62, VESSEL.z),
        Vec3::new(BAY.x, 1.62, BAY.z),
        Vec3::new(BAY.x, COUNTER + bh + 0.03, BAY.z),
    ]);
    let stream = part(&cylinder, &liquid, Transform::default());
    let bay = commands
        .spawn((
            Transform::from_translation(BAY),
            Visibility::Inherited,
            ChildOf(body),
        ))
        .id();
    for entity in pour.iter().chain(&fill).chain([&vessel, &stream]) {
        commands.entity(*entity).insert(Visibility::Hidden);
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
}
