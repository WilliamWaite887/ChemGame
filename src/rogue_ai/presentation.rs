//! Shared, client-local equipment dressing. Only public AiDevice state drives it.
use super::{AiDevice, AiWarning, DeviceRole, REQUIRED_STRIKES};
use bevy::{gltf::GltfAssetLabel, prelude::*};

pub(super) const MODEL_NAMES: [&str; 9] = [
    "ai_command_core",
    "ai_discharge_terminal",
    "ai_vent_bypass",
    "ai_monitor_mount",
    "ai_monitor_bar",
    "ai_isolation_handle",
    "ai_coupling_guard",
    "ai_coupling_link",
    "ai_vent_louver",
];

#[derive(Resource)]
pub(super) struct AiVisuals {
    models: [Handle<WorldAsset>; 9],
    lamp: Handle<Mesh>,
    floor_mark: Handle<Mesh>,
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
        lamp: meshes.add(Cuboid::new(0.17, 0.018, 0.012)),
        floor_mark: meshes.add(Cylinder::new(0.065, 0.012)),
        warning_floor: meshes.add(Cylinder::new(1.0, 0.025)),
        warning_vent: meshes.add(Cuboid::new(1.6, 1.3, 3.5)),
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
            base_color: Color::srgba(0.85, 0.35, 0.10, 0.27),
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
    Link { index: u8, face: i8 },
    Louver { row: u8, face: i8 },
    MonitorHead,
    Status,
    LinkLight(u8),
}

fn indicator_material(
    device: &AiDevice,
    hit: Option<u8>,
    visuals: &AiVisuals,
) -> Handle<StandardMaterial> {
    if device.isolated || hit.is_some_and(|index| index < device.damage) {
        visuals.dead.clone()
    } else if device.exposed || device.broken {
        visuals.exposed.clone()
    } else if device.charging {
        visuals.charging.clone()
    } else if device.rogue {
        visuals.live.clone()
    } else {
        visuals.idle.clone()
    }
}

pub(super) fn handle_transform(device: &AiDevice) -> Transform {
    match device.role {
        // Side-mounted channel clears the guard's entire downward sweep.
        DeviceRole::Core => Transform::from_xyz(
            0.46,
            if device.isolated {
                -0.21
            } else if device.broken {
                -0.14
            } else {
                -0.07
            },
            0.39,
        ),
        // The full-size grip is taller than this slot's available travel.
        DeviceRole::Vent => {
            Transform::from_xyz(0.0, if device.isolated { 0.165 } else { 0.205 }, 0.184)
                .with_scale(Vec3::splat(0.7))
        }
        _ => Transform::from_xyz(0.0, if device.isolated { -0.08 } else { 0.12 }, 0.19),
    }
}

fn monitor_status_at(face: i8) -> Vec3 {
    // The support is offset towards the rear: its faces are Z=0.03/-0.11.
    Vec3::new(0.0, -0.08, -0.04 + f32::from(face) * 0.076)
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
            // A wide open grille signals the impending burst. Manual isolation
            // settles it back to a small, harmless ventilation opening.
            let tilt = if device.charging {
                0.95
            } else if device.isolated {
                0.15
            } else {
                0.35
            };
            Some(
                Transform::from_xyz(0.0, -0.05 - f32::from(row) * 0.095, f32::from(face) * 0.18)
                    .with_rotation(rear_rotation(face) * Quat::from_rotation_x(tilt)),
            )
        }
        DeviceVisualPart::MonitorHead => Some(Transform::from_xyz(0.0, 0.12, 0.0).with_rotation(
            Quat::from_rotation_y(if device.rogue && !device.isolated {
                (seconds * 0.65).sin() * 0.32
            } else {
                0.0
            }),
        )),
        _ => None,
    }
}

pub(super) fn dress_devices(
    mut commands: Commands,
    visuals: Option<Res<AiVisuals>>,
    devices: Query<(Entity, &AiDevice), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, device) in &devices {
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                let shell = match device.role {
                    DeviceRole::Core => 0,
                    DeviceRole::Terminal => 1,
                    DeviceRole::Vent => 2,
                    DeviceRole::Monitor => 3,
                };
                parent.spawn((
                    Name::new(MODEL_NAMES[shell]),
                    WorldAssetRoot(visuals.models[shell].clone()),
                    DeviceVisualPart::Shell,
                    Transform::default(),
                ));
                if device.role == DeviceRole::Monitor {
                    let part = DeviceVisualPart::MonitorHead;
                    parent.spawn((
                        WorldAssetRoot(visuals.models[4].clone()),
                        part,
                        part_transform(device, part, 0.0).unwrap(),
                    ));
                }
                for face in [-1_i8, 1] {
                    if device.role != DeviceRole::Monitor {
                        let part = DeviceVisualPart::Handle(face);
                        parent.spawn((
                            WorldAssetRoot(visuals.models[5].clone()),
                            part,
                            part_transform(device, part, 0.0).unwrap(),
                        ));
                    }
                    let status_at = match device.role {
                        DeviceRole::Core => Vec3::new(0.19, 0.66, f32::from(face) * 0.34),
                        DeviceRole::Terminal => Vec3::new(0.0, -0.18, f32::from(face) * 0.196),
                        DeviceRole::Vent => Vec3::new(0.0, 0.29, f32::from(face) * 0.166),
                        DeviceRole::Monitor => monitor_status_at(face),
                    };
                    let circle = device.role == DeviceRole::Terminal;
                    parent.spawn((
                        Mesh3d(if circle {
                            visuals.floor_mark.clone()
                        } else {
                            visuals.lamp.clone()
                        }),
                        MeshMaterial3d(indicator_material(device, None, &visuals)),
                        DeviceVisualPart::Status,
                        Transform::from_translation(status_at)
                            .with_scale(if device.role == DeviceRole::Monitor {
                                Vec3::new(0.6, 1.0, 1.0)
                            } else {
                                Vec3::ONE
                            })
                            .with_rotation(if circle {
                                Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)
                            } else {
                                Quat::IDENTITY
                            }),
                    ));
                    if device.role == DeviceRole::Core {
                        let part = DeviceVisualPart::Cover(face);
                        parent.spawn((
                            WorldAssetRoot(visuals.models[6].clone()),
                            part,
                            cover_transform(device, face),
                        ));
                        for index in 0..REQUIRED_STRIKES {
                            let part = DeviceVisualPart::Link { index, face };
                            parent.spawn((
                                WorldAssetRoot(visuals.models[7].clone()),
                                part,
                                part_transform(device, part, 0.0).unwrap(),
                            ));
                            parent.spawn((
                                Mesh3d(visuals.lamp.clone()),
                                MeshMaterial3d(indicator_material(device, Some(index), &visuals)),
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
                    if device.role == DeviceRole::Vent {
                        for row in 0..3 {
                            let part = DeviceVisualPart::Louver { row, face };
                            parent.spawn((
                                WorldAssetRoot(visuals.models[8].clone()),
                                part,
                                part_transform(device, part, 0.0).unwrap(),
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
    for (part, parent, mut transform, material) in &mut parts {
        let Ok(device) = devices.get(parent.parent()) else {
            continue;
        };
        if let Some(target) = part_transform(device, *part, time.elapsed_secs()) {
            transform.translation = transform.translation.lerp(target.translation, blend);
            transform.rotation = transform.rotation.slerp(target.rotation, blend);
        }
        if let Some(mut material) = material {
            let hit = match part {
                DeviceVisualPart::LinkLight(index) => Some(*index),
                _ => None,
            };
            material.0 = indicator_material(device, hit, &visuals);
        }
    }
}

pub(super) fn dress_warnings(
    mut commands: Commands,
    visuals: Option<Res<AiVisuals>>,
    warnings: Query<(Entity, &AiWarning), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, warning) in &warnings {
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                parent.spawn((
                    Mesh3d(if warning.kind == 0 {
                        visuals.warning_floor.clone()
                    } else {
                        visuals.warning_vent.clone()
                    }),
                    MeshMaterial3d(visuals.warning.clone()),
                    Transform::default(),
                ));
            });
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

    #[test]
    fn exported_handles_stay_mounted_and_clear_the_guard_and_louvers() {
        for role in [DeviceRole::Core, DeviceRole::Vent] {
            let shell = if role == DeviceRole::Core {
                "ai_command_core"
            } else {
                "ai_vent_bypass"
            };
            let slot = if role == DeviceRole::Core {
                "handle slide channel"
            } else {
                "bypass lever slot"
            };
            let (slot_low, slot_high) = model_bounds(shell, Some(slot), Transform::IDENTITY);
            for face in [-1, 1] {
                for stage in 0..4 {
                    let device = AiDevice {
                        spot: "mount.test".into(),
                        role,
                        rogue: true,
                        isolated: stage == 3,
                        exposed: stage >= 1,
                        broken: stage >= 2,
                        damage: 0,
                        charging: stage == 0,
                    };
                    let at = part_transform(&device, DeviceVisualPart::Handle(face), 0.0).unwrap();
                    let (low, high) = model_bounds("ai_isolation_handle", None, at);
                    assert!(low.x >= slot_low.x - 0.001 && high.x <= slot_high.x + 0.001);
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
                    } else {
                        for row in 0..3 {
                            let at = part_transform(
                                &device,
                                DeviceVisualPart::Louver { row, face },
                                0.0,
                            )
                            .unwrap();
                            let (_, louver_high) = model_bounds("ai_vent_louver", None, at);
                            assert!(low.y > louver_high.y + 0.02, "grip strikes louver");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn monitor_lamps_touch_both_exported_post_faces() {
        let (low, high) = model_bounds(
            "ai_monitor_mount",
            Some("monitor support"),
            Transform::IDENTITY,
        );
        for face in [-1, 1] {
            let at = monitor_status_at(face);
            assert!(at.x - 0.051 >= low.x && at.x + 0.051 <= high.x);
            assert!(at.y - 0.009 >= low.y && at.y + 0.009 <= high.y);
            let gap = if face > 0 {
                at.z - 0.006 - high.z
            } else {
                low.z - (at.z + 0.006)
            };
            assert!(gap.abs() < 0.001, "floating monitor lamp: {gap}");
        }
    }

    fn visuals() -> AiVisuals {
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<StandardMaterial>::default();
        let lamp = meshes.add(Cuboid::new(0.17, 0.018, 0.012));
        AiVisuals {
            models: std::array::from_fn(|_| Handle::default()),
            lamp: lamp.clone(),
            floor_mark: lamp.clone(),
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
            role: DeviceRole::Core,
            rogue: false,
            isolated: true,
            exposed: false,
            broken: true,
            damage: 3,
            charging: false,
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
        assert!(
            world
                .query::<(&DeviceVisualPart, &ChildOf, &Transform)>()
                .iter(world)
                .any(
                    |(part, parent, at)| matches!(part, DeviceVisualPart::Cover(1))
                        && parent.parent() == second
                        && at.translation.y < -0.27
                )
        );
        app.world_mut().despawn(first);
        assert!(app.world().get_entity(second).is_ok());
        let world = app.world_mut();
        assert!(
            world
                .query::<&ChildOf>()
                .iter(world)
                .all(|parent| parent.parent() != first)
        );
    }
}
