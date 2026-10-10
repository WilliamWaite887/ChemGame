//! Shared, client-local equipment dressing. Only public AiDevice state drives it.
//!
//! The core is free-standing and double-faced (it is reached from two
//! concourses). Everything else is wall-mounted and single-faced: its origin
//! sits on the wall face and the map marker's yaw turns it to its room.
use super::{AiDevice, AiWarning, DeviceRole, DuctValve, HEAT_WARNING};
use bevy::{gltf::GltfAssetLabel, prelude::*};

/// The station kit's pipe manifold, reused as a duct valve.
const DUCT_MODEL: &str = "3dassets/station_starter_kit/glb/decor_eng_pipe_manifold.glb";
/// The manifold's origin is at floor level; a valve's spot is this high up
/// the wall.
const DUCT_MOUNT: f32 = 1.2;
/// The valve's status lamp, between the manifold's two gauges.
const DUCT_LAMP: Vec3 = Vec3::new(0.49, 1.18 - DUCT_MOUNT, 0.2);

pub(super) const MODEL_NAMES: [&str; 11] = [
    "ai_command_core",
    "ai_terminal_wall",
    "ai_vent_wall",
    "ai_camera_bracket",
    "ai_hub_air",
    "ai_hub_cameras",
    "ai_monitor_bar",
    "ai_isolation_handle",
    "ai_coupling_guard",
    "ai_coupling_link",
    "ai_vent_louver",
];
const BAR: usize = 6;
const HANDLE: usize = 7;
const GUARD: usize = 8;
const LINK: usize = 9;
const LOUVER: usize = 10;
/// The core's three links: one per purge stage.
const LINKS: u8 = 3;
/// The core's collision box around its root (1 m up), in its own frame: the
/// housing's 1.16 x 0.74 m footprint, floor to just above its cap.
pub(super) const CORE_HALF_EXTENTS: Vec3 = Vec3::new(0.58, 1.0, 0.37);

/// The core's collision box in world axes. Only X/Z turn with its yaw, the
/// same rule decoration envelopes follow.
pub(super) fn core_solid(at: &Transform) -> crate::lab::Solid {
    let footprint = at.rotation * Vec3::new(CORE_HALF_EXTENTS.x, 0.0, CORE_HALF_EXTENTS.z);
    let turned = at.rotation * Vec3::new(CORE_HALF_EXTENTS.x, 0.0, -CORE_HALF_EXTENTS.z);
    crate::lab::Solid {
        half_extents: Vec3::new(
            footprint.x.abs().max(turned.x.abs()),
            CORE_HALF_EXTENTS.y,
            footprint.z.abs().max(turned.z.abs()),
        ),
    }
}

#[derive(Resource)]
pub(super) struct AiVisuals {
    models: [Handle<WorldAsset>; 11],
    duct: Handle<WorldAsset>,
    lamp: Handle<Mesh>,
    warning_floor: Handle<Mesh>,
    warning_vent: Handle<Mesh>,
    idle: Handle<StandardMaterial>,
    live: Handle<StandardMaterial>,
    charging: Handle<StandardMaterial>,
    exposed: Handle<StandardMaterial>,
    dead: Handle<StandardMaterial>,
    warning: Handle<StandardMaterial>,
}

pub(super) fn prepare_visuals(
    mut commands: Commands,
    assets: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(AiVisuals {
        models: MODEL_NAMES.map(|name| {
            assets.load(GltfAssetLabel::Scene(0).from_asset(format!("3dassets/glb/{name}.glb")))
        }),
        duct: assets.load(GltfAssetLabel::Scene(0).from_asset(DUCT_MODEL)),
        lamp: meshes.add(Cuboid::new(0.17, 0.018, 0.012)),
        warning_floor: meshes.add(Annulus::new(0.91, 1.0)),
        warning_vent: meshes.add(Cuboid::new(1.0, 0.012, 1.0)),
        idle: materials.add(Color::srgb(0.33, 0.43, 0.45)),
        live: materials.add(StandardMaterial {
            base_color: Color::srgb(0.85, 0.35, 0.10),
            emissive: LinearRgba::rgb(1.2, 0.35, 0.06),
            ..default()
        }),
        charging: materials.add(StandardMaterial {
            base_color: Color::srgb(1.0, 0.55, 0.20),
            emissive: LinearRgba::rgb(3.0, 1.0, 0.2),
            ..default()
        }),
        exposed: materials.add(StandardMaterial {
            base_color: Color::srgb(0.65, 0.78, 0.70),
            emissive: LinearRgba::rgb(0.25, 0.35, 0.27),
            ..default()
        }),
        dead: materials.add(Color::srgb(0.055, 0.075, 0.08)),
        warning: materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 0.46, 0.10, 0.78),
            emissive: LinearRgba::rgb(1.5, 0.35, 0.04),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        }),
    });
}

#[derive(Component)]
pub(super) struct Dressed;

#[derive(Component, Clone, Copy)]
pub(super) enum DeviceVisualPart {
    Shell,
    Handle(i8),
    Cover(i8),
    Link {
        index: u8,
        face: i8,
    },
    Louver {
        row: u8,
        face: i8,
    },
    CameraHead,
    Status,
    /// Larger state strips on multiple approaches, separate from subtle glitches.
    Display,
    LinkLight(u8),
}

fn shell(role: DeviceRole) -> usize {
    match role {
        DeviceRole::Core => 0,
        DeviceRole::Terminal => 1,
        DeviceRole::Vent => 2,
        DeviceRole::Camera => 3,
        DeviceRole::AirHub => 4,
        DeviceRole::CameraHub => 5,
    }
}

/// The faces a role is dressed on: both for the free-standing core, the
/// front only for a wall unit.
fn faces(role: DeviceRole) -> &'static [i8] {
    if role == DeviceRole::Core {
        &[-1, 1]
    } else {
        &[1]
    }
}

/// A drifting fixture's indicator flicks amber for a moment every few
/// seconds, out of step with its neighbours.
fn blinking(device: &AiDevice, seconds: f32) -> bool {
    let phase = device.spot.bytes().map(f32::from).sum::<f32>() * 0.37;
    device.glitch && (seconds + phase).rem_euclid(4.3) < 0.15
}

fn indicator_material(
    device: &AiDevice,
    hit: Option<u8>,
    seconds: f32,
    visuals: &AiVisuals,
) -> Handle<StandardMaterial> {
    if device.isolated || device.offline || hit.is_some_and(|index| index < device.damage) {
        visuals.dead.clone()
    } else if device.exposed || device.broken {
        visuals.exposed.clone()
    } else if device.charging {
        visuals.charging.clone()
    } else if device.rogue || blinking(device, seconds) {
        visuals.live.clone()
    } else {
        visuals.idle.clone()
    }
}

/// Where a role's isolation grip sits: (x, live y, pulled y, z, scale).
fn handle_mount(role: DeviceRole) -> (f32, f32, f32, f32, f32) {
    match role {
        DeviceRole::Core => (0.46, -0.07, -0.21, 0.39, 1.0),
        // The full-size grip is taller than the vent slot's travel.
        DeviceRole::Vent => (0.0, 0.205, 0.165, 0.153, 0.7),
        DeviceRole::Terminal => (0.20, 0.06, -0.08, 0.177, 1.0),
        DeviceRole::AirHub | DeviceRole::CameraHub => (0.30, 0.23, 0.10, 0.533, 1.0),
        DeviceRole::Camera => (0.0, 0.0, 0.0, 0.0, 0.0),
    }
}

pub(super) fn handle_transform(device: &AiDevice) -> Transform {
    let (x, live, pulled, z, scale) = handle_mount(device.role);
    let y = if device.isolated {
        pulled
    } else if device.role == DeviceRole::Core && device.broken {
        // The completed purge leaves the grip in its ready pose.
        (live + pulled) * 0.5
    } else {
        live
    };
    Transform::from_xyz(x, y, z).with_scale(Vec3::splat(scale))
}

/// Where a role's louvers sit: (x, z), for the two roles that burst.
fn louver_mount(role: DeviceRole) -> Option<(f32, f32)> {
    match role {
        DeviceRole::Vent => Some((0.0, 0.152)),
        DeviceRole::AirHub => Some((-0.08, 0.524)),
        _ => None,
    }
}

fn status_at(role: DeviceRole, face: i8) -> Vec3 {
    match role {
        DeviceRole::Core => Vec3::new(0.19, 0.66, f32::from(face) * 0.34),
        DeviceRole::Terminal => Vec3::new(-0.08, 0.31, 0.142),
        DeviceRole::Vent => Vec3::new(-0.22, 0.22, 0.118),
        DeviceRole::Camera => Vec3::new(0.0, -0.07, 0.026),
        DeviceRole::AirHub | DeviceRole::CameraHub => Vec3::new(0.30, 0.50, 0.497),
    }
}

fn displays(role: DeviceRole, face: i8) -> Vec<Transform> {
    let z = f32::from(face);
    match role {
        DeviceRole::Core => vec![
            Transform::from_xyz(0.0, 0.666, z * 0.343).with_scale(Vec3::new(3.5, 3.0, 1.0)),
            Transform::from_xyz(z * 0.411, 0.30, 0.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
                .with_scale(Vec3::new(2.8, 2.0, 1.0)),
        ],
        DeviceRole::Terminal => {
            vec![Transform::from_xyz(-0.08, 0.17, 0.150).with_scale(Vec3::new(1.6, 3.0, 1.0))]
        }
        DeviceRole::AirHub | DeviceRole::CameraHub => {
            vec![Transform::from_xyz(-0.10, 0.46, 0.510).with_scale(Vec3::new(2.8, 2.2, 1.0))]
        }
        _ => Vec::new(),
    }
}

pub(super) fn cover_transform(device: &AiDevice, face: i8) -> Transform {
    let opened = device.exposed || device.broken || device.isolated;
    Transform::from_xyz(
        0.0,
        if opened { -0.28 } else { 0.32 },
        f32::from(face) * 0.36,
    )
    .with_rotation(Quat::from_rotation_y(if face < 0 {
        std::f32::consts::PI
    } else {
        0.0
    }))
}

fn part_transform(device: &AiDevice, part: DeviceVisualPart, seconds: f32) -> Option<Transform> {
    let rear_rotation =
        |face| Quat::from_rotation_y(if face < 0 { std::f32::consts::PI } else { 0.0 });
    match part {
        DeviceVisualPart::Handle(face) => {
            let mut transform = handle_transform(device);
            transform.translation.z *= f32::from(face);
            transform.rotation = rear_rotation(face);
            Some(transform)
        }
        DeviceVisualPart::Cover(face) => Some(cover_transform(device, face)),
        DeviceVisualPart::Link { index, face } => {
            let damaged = index < device.damage;
            Some(
                Transform::from_xyz(
                    (f32::from(index) - 1.0) * 0.22,
                    0.38 - if damaged { 0.08 } else { 0.0 },
                    f32::from(face) * 0.33,
                )
                .with_rotation(
                    rear_rotation(face) * Quat::from_rotation_z(if damaged { 0.45 } else { 0.0 }),
                ),
            )
        }
        DeviceVisualPart::Louver { row, face } => {
            // A wide open grille signals the impending burst. Isolation
            // settles it back to a small, harmless ventilation opening.
            let (x, z) = louver_mount(device.role)?;
            let tilt = if device.charging {
                0.95
            } else if device.isolated || device.offline {
                0.15
            } else {
                0.35
            };
            Some(
                Transform::from_xyz(x, -0.05 - f32::from(row) * 0.095, f32::from(face) * z)
                    .with_rotation(rear_rotation(face) * Quat::from_rotation_x(tilt)),
            )
        }
        DeviceVisualPart::CameraHead => Some(Transform::from_xyz(0.0, -0.11, 0.22).with_rotation(
            Quat::from_rotation_y(if device.rogue && !device.isolated {
                (seconds * 0.65).sin() * 0.45
            } else {
                0.0
            }),
        )),
        _ => None,
    }
}

pub(super) fn dress_devices(
    mut commands: Commands,
    time: Res<Time>,
    visuals: Option<Res<AiVisuals>>,
    devices: Query<(Entity, &AiDevice, &Transform), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    let seconds = time.elapsed_secs();
    for (entity, device, at) in &devices {
        if device.role == DeviceRole::Core {
            // Movement and reach treat it as solid on every peer, like a
            // decoration's envelope. The wall units sit flush and need none.
            commands.entity(entity).insert(core_solid(at));
        }
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                let shell = shell(device.role);
                parent.spawn((
                    Name::new(MODEL_NAMES[shell]),
                    WorldAssetRoot(visuals.models[shell].clone()),
                    DeviceVisualPart::Shell,
                    Transform::default(),
                ));
                if device.role == DeviceRole::Camera {
                    let part = DeviceVisualPart::CameraHead;
                    parent.spawn((
                        WorldAssetRoot(visuals.models[BAR].clone()),
                        part,
                        part_transform(device, part, seconds).unwrap(),
                    ));
                }
                for &face in faces(device.role) {
                    for at in displays(device.role, face) {
                        parent.spawn((
                            Mesh3d(visuals.lamp.clone()),
                            MeshMaterial3d(indicator_material(device, None, seconds, &visuals)),
                            DeviceVisualPart::Display,
                            at,
                        ));
                    }
                    if device.role != DeviceRole::Camera {
                        let part = DeviceVisualPart::Handle(face);
                        parent.spawn((
                            WorldAssetRoot(visuals.models[HANDLE].clone()),
                            part,
                            part_transform(device, part, seconds).unwrap(),
                        ));
                    }
                    parent.spawn((
                        Mesh3d(visuals.lamp.clone()),
                        MeshMaterial3d(indicator_material(device, None, seconds, &visuals)),
                        DeviceVisualPart::Status,
                        Transform::from_translation(status_at(device.role, face)).with_scale(
                            if device.role == DeviceRole::Camera {
                                Vec3::new(0.5, 1.0, 1.0)
                            } else {
                                Vec3::ONE
                            },
                        ),
                    ));
                    if device.role == DeviceRole::Core {
                        let part = DeviceVisualPart::Cover(face);
                        parent.spawn((
                            WorldAssetRoot(visuals.models[GUARD].clone()),
                            part,
                            cover_transform(device, face),
                        ));
                        for index in 0..LINKS {
                            let part = DeviceVisualPart::Link { index, face };
                            parent.spawn((
                                WorldAssetRoot(visuals.models[LINK].clone()),
                                part,
                                part_transform(device, part, seconds).unwrap(),
                            ));
                            parent.spawn((
                                Mesh3d(visuals.lamp.clone()),
                                MeshMaterial3d(indicator_material(
                                    device,
                                    Some(index),
                                    seconds,
                                    &visuals,
                                )),
                                DeviceVisualPart::LinkLight(index),
                                Transform::from_xyz(
                                    (f32::from(index) - 1.0) * 0.22,
                                    0.53,
                                    f32::from(face) * 0.34,
                                )
                                .with_scale(Vec3::new(0.25, 1.0, 1.0)),
                            ));
                        }
                    }
                    if louver_mount(device.role).is_some() {
                        for row in 0..3 {
                            let part = DeviceVisualPart::Louver { row, face };
                            parent.spawn((
                                WorldAssetRoot(visuals.models[LOUVER].clone()),
                                part,
                                part_transform(device, part, seconds).unwrap(),
                            ));
                        }
                    }
                }
            });
    }
}

pub(super) fn refresh_devices(
    time: Res<Time>,
    visuals: Option<Res<AiVisuals>>,
    devices: Query<&AiDevice>,
    mut parts: Query<(
        &DeviceVisualPart,
        &ChildOf,
        &mut Transform,
        Option<&mut MeshMaterial3d<StandardMaterial>>,
    )>,
) {
    let Some(visuals) = visuals else { return };
    let blend = 1.0 - (-time.delta_secs() * 14.0).exp();
    let seconds = time.elapsed_secs();
    for (part, parent, mut transform, material) in &mut parts {
        let Ok(device) = devices.get(parent.parent()) else {
            continue;
        };
        if let Some(target) = part_transform(device, *part, seconds) {
            transform.translation = transform.translation.lerp(target.translation, blend);
            transform.rotation = transform.rotation.slerp(target.rotation, blend);
        }
        if let Some(mut material) = material {
            let hit = match part {
                DeviceVisualPart::LinkLight(index) => Some(*index),
                _ => None,
            };
            let wanted = indicator_material(device, hit, seconds, &visuals);
            if material.0 != wanted {
                material.0 = wanted;
            }
        }
    }
}

pub(super) fn dress_warnings(
    mut commands: Commands,
    visuals: Option<Res<AiVisuals>>,
    warnings: Query<(Entity, &AiWarning, &Transform), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, warning, root) in &warnings {
        let floor_y = 0.045 - root.translation.y;
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                if warning.kind == 1 {
                    // Exact vent lane edges, with travelling direction chevrons.
                    // The old solid volume hid the equipment behind it.
                    for x in [-0.8, 0.8] {
                        parent.spawn((
                            Mesh3d(visuals.warning_vent.clone()),
                            MeshMaterial3d(visuals.warning.clone()),
                            Transform::from_xyz(x, floor_y, 0.1)
                                .with_scale(Vec3::new(0.035, 1.0, 3.3)),
                        ));
                    }
                    for index in 0..5 {
                        for side in [-1.0, 1.0] {
                            let base = Vec3::new(
                                side * 0.19,
                                floor_y + 0.005,
                                -1.35 + index as f32 * 0.63,
                            );
                            parent.spawn((
                                Mesh3d(visuals.warning_vent.clone()),
                                MeshMaterial3d(visuals.warning.clone()),
                                WarningMotion {
                                    base,
                                    phase: index as f32 * 0.18,
                                    flow: true,
                                },
                                Transform::from_translation(base)
                                    .with_rotation(Quat::from_rotation_y(-side * 0.65))
                                    .with_scale(Vec3::new(0.045, 1.0, 0.45)),
                            ));
                        }
                    }
                } else {
                    let radius = if warning.kind == HEAT_WARNING {
                        super::attacks::HEAT_RADIUS
                    } else {
                        1.0
                    };
                    parent.spawn((
                        Mesh3d(visuals.warning_floor.clone()),
                        MeshMaterial3d(visuals.warning.clone()),
                        Transform::from_xyz(0.0, floor_y, 0.0)
                            .with_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2))
                            .with_scale(Vec3::splat(radius)),
                    ));
                    for index in 0..8 {
                        let angle = index as f32 * std::f32::consts::TAU / 8.0;
                        let base = Vec3::new(
                            angle.sin() * radius * 0.82,
                            floor_y + 0.006,
                            angle.cos() * radius * 0.82,
                        );
                        parent.spawn((
                            Mesh3d(visuals.warning_vent.clone()),
                            MeshMaterial3d(visuals.warning.clone()),
                            WarningMotion {
                                base,
                                phase: index as f32 * 0.09,
                                flow: false,
                            },
                            Transform::from_translation(base)
                                .with_rotation(Quat::from_rotation_y(angle))
                                .with_scale(Vec3::new(0.028, 1.0, 0.15 * radius)),
                        ));
                    }
                }
            });
    }
}

#[derive(Component)]
pub(super) struct WarningMotion {
    base: Vec3,
    phase: f32,
    flow: bool,
}

pub(super) fn animate_warnings(
    time: Res<Time>,
    mut marks: Query<(&WarningMotion, &mut Transform)>,
) {
    for (motion, mut at) in &mut marks {
        if motion.flow {
            at.translation.z =
                -1.55 + (motion.base.z + 1.55 + time.elapsed_secs() * 1.2).rem_euclid(3.3);
        }
        at.translation.y =
            motion.base.y + (time.elapsed_secs() * 5.0 - motion.phase).sin().max(0.0) * 0.015;
    }
}

/// A duct valve's status lamp.
#[derive(Component)]
pub(super) struct DuctLamp;

/// Dark when shut, flickering while a dose runs down it, green when open.
fn duct_material(valve: &DuctValve, seconds: f32, visuals: &AiVisuals) -> Handle<StandardMaterial> {
    if !valve.open {
        visuals.dead.clone()
    } else if valve.flowing && seconds.rem_euclid(0.5) < 0.25 {
        visuals.charging.clone()
    } else {
        visuals.exposed.clone()
    }
}

/// Dresses a replicated duct valve on every peer. `PourTarget` goes on here
/// too, so each peer's prompt offers the pour.
pub(super) fn dress_ducts(
    mut commands: Commands,
    time: Res<Time>,
    visuals: Option<Res<AiVisuals>>,
    valves: Query<(Entity, &DuctValve), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, valve) in &valves {
        commands
            .entity(entity)
            .insert((Dressed, crate::interaction::PourTarget))
            .with_children(|parent| {
                parent.spawn((
                    Name::new("duct_valve"),
                    WorldAssetRoot(visuals.duct.clone()),
                    Transform::from_xyz(0.0, -DUCT_MOUNT, 0.0),
                ));
                parent.spawn((
                    Mesh3d(visuals.lamp.clone()),
                    MeshMaterial3d(duct_material(valve, time.elapsed_secs(), &visuals)),
                    DuctLamp,
                    Transform::from_translation(DUCT_LAMP),
                ));
            });
    }
}

pub(super) fn refresh_ducts(
    time: Res<Time>,
    visuals: Option<Res<AiVisuals>>,
    valves: Query<&DuctValve>,
    mut lamps: Query<(&ChildOf, &mut MeshMaterial3d<StandardMaterial>), With<DuctLamp>>,
) {
    let Some(visuals) = visuals else { return };
    for (parent, mut material) in &mut lamps {
        let Ok(valve) = valves.get(parent.parent()) else {
            continue;
        };
        let wanted = duct_material(valve, time.elapsed_secs(), &visuals);
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use the exported geometry, so changing either the model or the runtime
    // pose can expose a mounting/clearance regression.
    fn model_bounds(name: &str, selected: Option<&str>, pose: Transform) -> (Vec3, Vec3) {
        fn visit(
            node: gltf::Node,
            parent: Mat4,
            selected: Option<&str>,
            low: &mut Vec3,
            high: &mut Vec3,
        ) {
            let matrix = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
            if selected.is_none_or(|name| node.name().is_some_and(|n| n.starts_with(name))) {
                if let Some(mesh) = node.mesh() {
                    for primitive in mesh.primitives() {
                        let bounds = primitive.bounding_box();
                        for x in [bounds.min[0], bounds.max[0]] {
                            for y in [bounds.min[1], bounds.max[1]] {
                                for z in [bounds.min[2], bounds.max[2]] {
                                    let point = matrix.transform_point3(Vec3::new(x, y, z));
                                    *low = low.min(point);
                                    *high = high.max(point);
                                }
                            }
                        }
                    }
                }
            }
            for child in node.children() {
                visit(child, matrix, selected, low, high);
            }
        }
        let bytes = std::fs::read(format!("assets/3dassets/glb/{name}.glb")).unwrap();
        let model = gltf::Gltf::from_slice(&bytes).unwrap();
        let mut low = Vec3::splat(f32::INFINITY);
        let mut high = Vec3::splat(f32::NEG_INFINITY);
        for node in model.scenes().next().unwrap().nodes() {
            visit(node, pose.to_matrix(), selected, &mut low, &mut high);
        }
        assert!(
            low.is_finite() && high.is_finite(),
            "missing geometry {name} {selected:?}"
        );
        (low, high)
    }

    fn device(role: DeviceRole) -> AiDevice {
        AiDevice::idle("mount.test", role)
    }

    #[test]
    fn exported_handles_stay_mounted_and_clear_the_guard_and_louvers() {
        for (role, shell, slot) in [
            (DeviceRole::Core, "ai_command_core", "handle slide channel"),
            (DeviceRole::Vent, "ai_vent_wall", "bypass lever slot"),
            (DeviceRole::Terminal, "ai_terminal_wall", "handle guide"),
            (DeviceRole::AirHub, "ai_hub_air", "handle guide"),
            (DeviceRole::CameraHub, "ai_hub_cameras", "handle guide"),
        ] {
            let (slot_low, slot_high) = model_bounds(shell, Some(slot), Transform::IDENTITY);
            for &face in faces(role) {
                for stage in 0..4 {
                    let device = AiDevice {
                        rogue: true,
                        isolated: stage == 3,
                        exposed: stage >= 1,
                        broken: stage >= 2,
                        charging: stage == 0,
                        ..device(role)
                    };
                    let at = part_transform(&device, DeviceVisualPart::Handle(face), 0.0).unwrap();
                    let (low, high) = model_bounds("ai_isolation_handle", None, at);
                    assert!(
                        low.x >= slot_low.x - 0.001 && high.x <= slot_high.x + 0.001,
                        "{role:?} grip leaves its channel sideways"
                    );
                    assert!(
                        low.y >= slot_low.y - 0.001 && high.y <= slot_high.y + 0.001,
                        "{role:?} stage {stage} grip must remain inside its channel"
                    );
                    let mount_gap = if face > 0 {
                        low.z - slot_high.z
                    } else {
                        slot_low.z - high.z
                    };
                    assert!(
                        mount_gap.abs() < 0.005,
                        "{role:?} detached grip: {mount_gap}"
                    );
                    if role == DeviceRole::Core {
                        let (_, guard_high) =
                            model_bounds("ai_coupling_guard", None, cover_transform(&device, face));
                        assert!(low.x > guard_high.x + 0.02, "guard covers isolation grip");
                    }
                    if louver_mount(role).is_some() {
                        for row in 0..3 {
                            let at = part_transform(
                                &device,
                                DeviceVisualPart::Louver { row, face },
                                0.0,
                            )
                            .unwrap();
                            let (louver_low, louver_high) =
                                model_bounds("ai_vent_louver", None, at);
                            let overlaps_x = louver_low.x < high.x && louver_high.x > low.x;
                            assert!(
                                !overlaps_x || low.y > louver_high.y + 0.02,
                                "{role:?} grip strikes louver"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wall_units_stand_entirely_in_front_of_their_wall() {
        for name in [
            "ai_terminal_wall",
            "ai_vent_wall",
            "ai_camera_bracket",
            "ai_hub_air",
            "ai_hub_cameras",
        ] {
            let (low, _) = model_bounds(name, None, Transform::IDENTITY);
            assert!(
                low.z >= -0.001,
                "{name} pokes {:.3} m into its wall",
                -low.z
            );
        }
    }

    fn visuals() -> AiVisuals {
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<StandardMaterial>::default();
        let lamp = meshes.add(Cuboid::new(0.17, 0.018, 0.012));
        AiVisuals {
            models: std::array::from_fn(|_| Handle::default()),
            duct: Handle::default(),
            lamp: lamp.clone(),
            warning_floor: lamp.clone(),
            warning_vent: lamp,
            idle: materials.add(Color::srgb(0.3, 0.4, 0.4)),
            live: materials.add(Color::srgb(0.8, 0.3, 0.1)),
            charging: materials.add(Color::srgb(1.0, 0.5, 0.2)),
            exposed: materials.add(Color::srgb(0.6, 0.8, 0.7)),
            dead: materials.add(Color::BLACK),
            warning: materials.add(Color::srgb(0.8, 0.3, 0.1)),
        }
    }

    #[test]
    fn every_runtime_ai_model_is_a_pack_required_self_contained_scene() {
        let manifest = include_str!("../../release/assets.ron");
        for name in MODEL_NAMES {
            let path = format!("3dassets/glb/{name}.glb");
            let bytes = std::fs::read(format!("assets/{path}")).unwrap();
            let glb = gltf::Gltf::from_slice(&bytes).unwrap();
            assert_eq!(glb.scenes().count(), 1, "{name}");
            assert!(glb.blob.is_some(), "{name}: geometry must be embedded");
            assert!(glb.meshes().next().is_some(), "{name}: no visible mesh");
            assert!(
                glb.images()
                    .all(|image| matches!(image.source(), gltf::image::Source::View { .. })),
                "{name}: external texture dependency"
            );
            assert!(
                manifest.contains(&format!("\"{path}\"")),
                "{name}: missing required export"
            );
        }
    }

    #[test]
    fn saved_public_states_dress_independently_and_only_animate_children() {
        let visuals = visuals();
        let dead = visuals.dead.clone();
        let live = visuals.live.clone();
        let mut app = App::new();
        app.insert_resource(visuals)
            .insert_resource(Time::<()>::default())
            .add_systems(Update, (dress_devices, refresh_devices).chain());
        let core = AiDevice {
            spot: "test.core".into(),
            isolated: true,
            broken: true,
            damage: 3,
            ..device(DeviceRole::Core)
        };
        let first_at = Transform::from_xyz(2.0, 1.0, 3.0);
        let first = app.world_mut().spawn((core.clone(), first_at)).id();
        let second = app
            .world_mut()
            .spawn((
                AiDevice {
                    spot: "test.second".into(),
                    isolated: false,
                    rogue: true,
                    broken: false,
                    damage: 0,
                    ..core
                },
                Transform::from_xyz(8.0, 1.0, 3.0),
            ))
            .id();
        app.update();
        let world = app.world_mut();
        for (part, parent, material) in world
            .query::<(
                &DeviceVisualPart,
                &ChildOf,
                &MeshMaterial3d<StandardMaterial>,
            )>()
            .iter(world)
        {
            if matches!(
                part,
                DeviceVisualPart::Status | DeviceVisualPart::LinkLight(_)
            ) {
                assert_eq!(
                    material.0,
                    if parent.parent() == first {
                        dead.clone()
                    } else {
                        live.clone()
                    }
                );
            }
        }
        let before = *app.world().get::<Transform>(second).unwrap();
        app.world_mut().get_mut::<AiDevice>(second).unwrap().exposed = true;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(1));
        app.update();
        assert_eq!(*app.world().get::<Transform>(first).unwrap(), first_at);
        assert_eq!(*app.world().get::<Transform>(second).unwrap(), before);
        let world = app.world_mut();
        assert!(world
            .query::<(&DeviceVisualPart, &ChildOf, &Transform)>()
            .iter(world)
            .any(
                |(part, parent, at)| matches!(part, DeviceVisualPart::Cover(1))
                    && parent.parent() == second
                    && at.translation.y < -0.27
            ));
        app.world_mut().despawn(first);
        assert!(app.world().get_entity(second).is_ok());
        let world = app.world_mut();
        assert!(world
            .query::<&ChildOf>()
            .iter(world)
            .all(|parent| parent.parent() != first));
    }

    #[test]
    fn a_replicated_duct_valve_dresses_on_any_peer_and_shows_its_state() {
        let visuals = visuals();
        let dead = visuals.dead.clone();
        let open = visuals.exposed.clone();
        let mut app = App::new();
        app.insert_resource(visuals)
            .insert_resource(Time::<()>::default())
            .add_systems(Update, (dress_ducts, refresh_ducts).chain());
        let valve = app
            .world_mut()
            .spawn((
                DuctValve {
                    vent: "ai.vent.medical".into(),
                    open: false,
                    flowing: false,
                },
                Transform::default(),
            ))
            .id();
        app.update();
        assert!(
            app.world()
                .get::<crate::interaction::PourTarget>(valve)
                .is_some(),
            "every peer's prompt must offer the pour"
        );
        let lamp = |app: &mut App| {
            let world = app.world_mut();
            world
                .query_filtered::<(&ChildOf, &MeshMaterial3d<StandardMaterial>), With<DuctLamp>>()
                .iter(world)
                .find(|(parent, _)| parent.parent() == valve)
                .map(|(_, material)| material.0.clone())
                .expect("the valve has a lamp")
        };
        assert_eq!(lamp(&mut app), dead, "shut");
        app.world_mut().get_mut::<DuctValve>(valve).unwrap().open = true;
        app.update();
        assert_eq!(lamp(&mut app), open, "open");
    }

    #[test]
    fn a_drifting_terminal_blinks_only_for_a_moment() {
        let device = AiDevice {
            glitch: true,
            ..device(DeviceRole::Terminal)
        };
        let lit = (0..430)
            .filter(|tick| blinking(&device, *tick as f32 * 0.01))
            .count();
        assert!(lit > 0 && lit < 30, "blinked {lit} of 430 ticks");
        assert!(!blinking(
            &AiDevice {
                glitch: false,
                ..device
            },
            0.0
        ));
    }
}
