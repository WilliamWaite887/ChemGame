use super::*;
use crate::player::{LocalPlayer, PlayerCamera};

pub(super) struct BenchPresentationPlugin;
impl Plugin for BenchPresentationPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                dress_benches,
                dress_kits,
                clear_decorative_tools,
                align_vessels,
                animate_apparatus,
                animate_flow_particles,
                animate_outlets,
                animate_surface_ripples,
            )
                .chain()
                .run_if(in_state(AppState::Playing)),
        )
        .add_systems(
            Update,
            focus_camera
                .after(crate::player::follow_chemist)
                .after(super::ui::BenchUiUpdate)
                .run_if(in_state(AppState::Playing)),
        );
    }
}
#[derive(Component)]
struct Apparatus;
#[derive(Component)]
struct Stream {
    bench: Entity,
    index: usize,
}
#[derive(Component)]
struct Bubble {
    bench: Entity,
    index: usize,
}
#[derive(Component)]
struct FlowParticle {
    bench: Entity,
    index: usize,
    path: std::sync::Arc<[Vec3]>,
    phase: f32,
}
#[derive(Component)]
struct ValveHandle {
    bench: Entity,
    index: usize,
}
#[derive(Component)]
struct Outlet {
    bench: Entity,
    index: usize,
    start: Vec3,
}
#[derive(Component)]
struct SurfaceRipple {
    bench: Entity,
    index: usize,
    start: Vec3,
    phase: f32,
}
#[derive(Component)]
struct ThermalLamp(Entity);
#[derive(Component)]
struct ModuleVisual {
    bench: Entity,
    kind: BenchModuleKind,
}

fn beam(a: Vec3, b: Vec3, radius: f32) -> Transform {
    let delta = b - a;
    Transform::from_translation((a + b) * 0.5)
        .with_rotation(Quat::from_rotation_arc(Vec3::Y, delta.normalize_or_zero()))
        .with_scale(Vec3::new(radius, delta.length(), radius))
}

fn dress_benches(
    mut commands: Commands,
    benches: Query<Entity, (With<BenchState>, Without<Apparatus>)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for bench in &benches {
        let steel = materials.add(StandardMaterial {
            base_color: Color::srgb(0.28, 0.34, 0.38),
            metallic: 0.75,
            perceptual_roughness: 0.25,
            ..default()
        });
        let ceramic = materials.add(StandardMaterial {
            base_color: Color::srgb(0.82, 0.85, 0.82),
            perceptual_roughness: 0.4,
            ..default()
        });
        let glass = materials.add(StandardMaterial {
            base_color: Color::srgba(0.55, 0.86, 0.9, 0.18),
            alpha_mode: AlphaMode::Blend,
            perceptual_roughness: 0.1,
            ..default()
        });
        let cube = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
        let cylinder = meshes.add(Cylinder::new(1.0, 1.0));
        commands.entity(bench).insert(Apparatus).with_children(|p| {
            for socket in BenchSocket::ALL {
                let at = socket.offset();
                // Raised gravity stands expose the beakers and the route of the liquid.
                if socket.index() < 2 {
                    p.spawn((
                        Mesh3d(cylinder.clone()),
                        MeshMaterial3d(steel.clone()),
                        beam(
                            Vec3::new(at.x, 0.47, -0.23),
                            Vec3::new(at.x, 1.23, -0.23),
                            0.018,
                        ),
                    ));
                    p.spawn((
                        Mesh3d(cube.clone()),
                        MeshMaterial3d(steel.clone()),
                        Transform::from_translation(Vec3::new(at.x, at.y - 0.025, at.z))
                            .with_scale(Vec3::new(0.24, 0.035, 0.28)),
                    ));
                } else {
                    let height = if socket == BenchSocket::Reaction {
                        0.135
                    } else {
                        0.035
                    };
                    p.spawn((
                        Mesh3d(cylinder.clone()),
                        MeshMaterial3d(ceramic.clone()),
                        Transform::from_translation(at - Vec3::Y * (height * 0.5))
                            .with_scale(Vec3::new(0.16, height, 0.16)),
                    ));
                    if socket == BenchSocket::Reaction {
                        for x in [-0.08, 0.08] {
                            p.spawn((
                                Mesh3d(cube.clone()),
                                MeshMaterial3d(steel.clone()),
                                Transform::from_translation(at + Vec3::new(x, 0.035, 0.015))
                                    .with_scale(Vec3::new(0.025, 0.07, 0.035)),
                            ));
                        }
                    }
                }
            }
            dress_piping(
                p,
                bench,
                &cube,
                &cylinder,
                &steel,
                &glass,
                &mut meshes,
                &mut materials,
            );
            for kind in BenchModuleKind::ALL {
                let (position, scale, color) = match kind {
                    BenchModuleKind::HeatPlate => (
                        Vec3::new(0.23, 0.51, 0.0),
                        Vec3::new(0.34, 0.07, 0.34),
                        Color::srgb(0.12, 0.16, 0.18),
                    ),
                    BenchModuleKind::DosingPump => (
                        Vec3::new(-0.92, 0.62, -0.24),
                        Vec3::new(0.23, 0.24, 0.18),
                        Color::srgb(0.12, 0.47, 0.57),
                    ),
                    BenchModuleKind::CoolingCoil => (
                        Vec3::new(0.48, 0.55, -0.27),
                        Vec3::new(0.2, 0.16, 0.18),
                        Color::srgb(0.3, 0.58, 0.72),
                    ),
                    BenchModuleKind::DualFeed => (
                        Vec3::new(-0.25, 0.55, -0.32),
                        Vec3::new(0.34, 0.15, 0.18),
                        Color::srgb(0.15, 0.22, 0.27),
                    ),
                };
                let material = materials.add(StandardMaterial {
                    base_color: color,
                    metallic: 0.45,
                    perceptual_roughness: 0.3,
                    ..default()
                });
                p.spawn((
                    ModuleVisual { bench, kind },
                    Mesh3d(cube.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(position).with_scale(scale),
                    Visibility::Hidden,
                ));
                if kind == BenchModuleKind::DosingPump {
                    p.spawn((
                        ModuleVisual { bench, kind },
                        Mesh3d(cylinder.clone()),
                        MeshMaterial3d(ceramic.clone()),
                        Transform::from_xyz(-0.92, 0.65, -0.13)
                            .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
                            .with_scale(Vec3::new(0.065, 0.025, 0.065)),
                        Visibility::Hidden,
                    ));
                }
                if kind == BenchModuleKind::CoolingCoil {
                    let coil = meshes.add(Torus::new(0.085, 0.095));
                    for ring in 0..4 {
                        p.spawn((
                            ModuleVisual { bench, kind },
                            Mesh3d(coil.clone()),
                            MeshMaterial3d(steel.clone()),
                            Transform::from_xyz(0.23, 0.60 + ring as f32 * 0.025, 0.0),
                            Visibility::Hidden,
                        ));
                    }
                }
                if kind == BenchModuleKind::DualFeed {
                    for x in [-0.34, -0.17] {
                        p.spawn((
                            ModuleVisual { bench, kind },
                            Mesh3d(cylinder.clone()),
                            MeshMaterial3d(ceramic.clone()),
                            Transform::from_xyz(x, 0.635, -0.30)
                                .with_scale(Vec3::new(0.035, 0.02, 0.035)),
                            Visibility::Hidden,
                        ));
                    }
                }
            }
            p.spawn((
                ThermalLamp(bench),
                Mesh3d(cylinder.clone()),
                MeshMaterial3d(materials.add(StandardMaterial::default())),
                Transform::from_xyz(0.23, 0.5, 0.21).with_scale(Vec3::new(0.035, 0.015, 0.035)),
            ));
            let bubble = meshes.add(Sphere::new(0.009));
            let bubble_material = materials.add(StandardMaterial {
                base_color: Color::srgba(0.85, 0.97, 1.0, 0.42),
                alpha_mode: AlphaMode::Blend,
                perceptual_roughness: 0.08,
                ..default()
            });
            for index in 0..10 {
                p.spawn((
                    Bubble { bench, index },
                    Mesh3d(bubble.clone()),
                    MeshMaterial3d(bubble_material.clone()),
                    Transform::default(),
                    Visibility::Hidden,
                ));
            }
        });
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn animate_apparatus(
    time: Res<Time>,
    db: Res<ChemDb>,
    benches: Query<&BenchState>,
    liquids: Query<(&InBench, &Container, Option<&BenchAgitation>)>,
    mut streams: Query<
        (&Stream, &mut Visibility, &MeshMaterial3d<StandardMaterial>),
        (Without<Bubble>, Without<ModuleVisual>),
    >,
    mut bubbles: Query<
        (&Bubble, &mut Transform, &mut Visibility),
        (Without<Stream>, Without<ModuleVisual>),
    >,
    mut modules: Query<(&ModuleVisual, &mut Visibility), (Without<Stream>, Without<Bubble>)>,
    lamps: Query<(&ThermalLamp, &MeshMaterial3d<StandardMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (stream, mut visible, mat) in &mut streams {
        let flowing = benches
            .get(stream.bench)
            .is_ok_and(|b| b.flowing[stream.index].is_positive());
        *visible = if flowing {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if flowing {
            if let (Ok(state), Some(mut material)) =
                (benches.get(stream.bench), materials.get_mut(mat))
            {
                let c = state.flow_colors[stream.index];
                material.base_color = Color::srgb(c[0], c[1], c[2]);
            }
        }
    }
    for (b, mut t, mut v) in &mut bubbles {
        let liquid = liquids
            .iter()
            .find(|(s, _, _)| s.bench == b.bench && s.socket == BenchSocket::Reaction);
        let active = liquid.is_some_and(|(_, c, a)| {
            if let Some(a) = a {
                chem_sim::is_reacting_with_activation(&c.solution, &db.reactions, &a.0)
            } else {
                chem_sim::is_reacting(&c.solution, &db.reactions)
            }
        });
        *v = if active {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if let Some((_, c, _)) = liquid {
            let (radius, height, center) = crate::containers::liquid_geometry(c.kind);
            let fraction =
                (c.solution.total_volume().as_f32() / c.kind.capacity().as_f32()).clamp(0.02, 1.0);
            let phase = (time.elapsed_secs() * 1.1 + b.index as f32 * 0.103).fract();
            let angle = b.index as f32 * 2.4 + time.elapsed_secs() * 0.25;
            let swell = (phase * std::f32::consts::PI).sin();
            // The liquid column is opaque. Surface bubbles must break through
            // it rather than remaining completely hidden inside that mesh.
            t.scale = Vec3::splat(0.35 + swell * 0.65);
            t.translation = BenchSocket::Reaction.vessel_offset(c.kind)
                + Vec3::new(
                    angle.cos() * radius * 0.58,
                    center - height * 0.5 + height * fraction + phase * 0.012 - 0.003,
                    angle.sin() * radius * 0.58,
                );
        }
    }
    for (m, mut v) in &mut modules {
        *v = if benches.get(m.bench).is_ok_and(|s| s.has(m.kind)) {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
    for (lamp, mat) in &lamps {
        if let (Ok(s), Some(mut m)) = (benches.get(lamp.0), materials.get_mut(mat)) {
            let hot = s.powered && s.temperature > 293.15;
            let cold = s.powered && s.temperature < 293.15;
            m.base_color = if hot {
                Color::srgb(0.9, 0.28, 0.08)
            } else if cold {
                Color::srgb(0.1, 0.5, 0.95)
            } else {
                Color::srgb(0.12, 0.18, 0.15)
            };
            m.emissive = if hot {
                LinearRgba::new(2.0, 0.25, 0.03, 1.0)
            } else {
                LinearRgba::BLACK
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dress_piping(
    parent: &mut ChildSpawnerCommands,
    bench: Entity,
    cube: &Handle<Mesh>,
    cylinder: &Handle<Mesh>,
    steel: &Handle<StandardMaterial>,
    glass: &Handle<StandardMaterial>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) {
    use super::piping::{routes, tube_mesh, INNER_RADIUS, OUTER_RADIUS, UNION_RADIUS};
    let union = materials.add(StandardMaterial {
        base_color: Color::srgb(0.66, 0.55, 0.32),
        metallic: 0.8,
        perceptual_roughness: 0.28,
        ..default()
    });
    let sleeve = meshes.add(tube_mesh(
        &[Vec3::NEG_Y * 0.5, Vec3::Y * 0.5],
        UNION_RADIUS,
        INNER_RADIUS,
    ));
    let clip = meshes.add(tube_mesh(
        &[Vec3::NEG_Y * 0.5, Vec3::Y * 0.5],
        0.019,
        OUTER_RADIUS + 0.0005,
    ));
    let valve_body = meshes.add(tube_mesh(
        &[Vec3::NEG_Y * 0.5, Vec3::Y * 0.5],
        0.022,
        INNER_RADIUS,
    ));
    let packet = meshes.add(Sphere::new(0.0045));
    let ripple = meshes.add(Torus::new(0.92, 1.0));
    // A bolted rear gantry carries the pipe clips. Feed B's bracket reaches
    // over A before descending, so the support does not cut through A's line.
    for x in [-0.92, 1.04] {
        parent.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(steel.clone()),
            Transform::from_xyz(x, 0.48, -0.23).with_scale(Vec3::new(0.10, 0.02, 0.10)),
        ));
        if x > 0.0 {
            parent.spawn((
                Mesh3d(cylinder.clone()),
                MeshMaterial3d(steel.clone()),
                beam(Vec3::new(x, 0.48, -0.23), Vec3::new(x, 1.23, -0.23), 0.014),
            ));
        }
    }
    parent.spawn((
        Mesh3d(cube.clone()),
        MeshMaterial3d(steel.clone()),
        Transform::from_xyz(0.05, 1.23, -0.23).with_scale(Vec3::new(2.04, 0.025, 0.025)),
    ));
    // A small task light is mounted to the underside of the existing gantry.
    parent.spawn((
        Mesh3d(cube.clone()),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.75, 0.92, 1.0),
            emissive: LinearRgba::new(2.0, 2.5, 3.0, 1.0),
            ..default()
        })),
        Transform::from_xyz(0.23, 1.2125, -0.23).with_scale(Vec3::new(0.10, 0.01, 0.02)),
    ));
    parent.spawn((
        PointLight {
            color: Color::srgb(0.75, 0.92, 1.0),
            intensity: 3500.0,
            range: 1.1,
            radius: 0.04,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.23, 1.19, -0.205),
    ));
    for (a, b) in [
        (
            Vec3::new(-0.65, 1.23, -0.23),
            Vec3::new(-0.65, 1.207, -0.168),
        ),
        (Vec3::new(-0.15, 1.23, -0.23), Vec3::new(-0.15, 1.23, 0.095)),
        (
            Vec3::new(-0.15, 1.23, 0.095),
            Vec3::new(-0.15, 1.149, 0.095),
        ),
        (Vec3::new(0.60, 1.23, -0.23), Vec3::new(0.60, 0.96, -0.23)),
        (Vec3::new(0.60, 0.96, -0.23), Vec3::new(0.60, 0.96, 0.181)),
    ] {
        parent.spawn((
            Mesh3d(cylinder.clone()),
            MeshMaterial3d(steel.clone()),
            beam(a, b, 0.006),
        ));
    }
    for anchor in [
        Vec3::new(-0.65, 1.20, -0.15),
        Vec3::new(-0.15, 1.13, 0.095),
        Vec3::new(0.60, 0.96, 0.20),
    ] {
        parent.spawn((
            Mesh3d(clip.clone()),
            MeshMaterial3d(steel.clone()),
            beam(anchor - Vec3::X * 0.012, anchor + Vec3::X * 0.012, 1.0),
        ));
    }
    for route in routes() {
        let liquid = materials.add(StandardMaterial {
            unlit: true,
            ..default()
        });
        parent.spawn((
            Name::new(format!("Bench reagent line {}", route.index)),
            Mesh3d(meshes.add(tube_mesh(&route.points, OUTER_RADIUS, INNER_RADIUS))),
            MeshMaterial3d(glass.clone()),
            Transform::default(),
        ));
        parent.spawn((
            Stream {
                bench,
                index: route.index,
            },
            Mesh3d(meshes.add(tube_mesh(&route.points, 0.0055, 0.0))),
            MeshMaterial3d(liquid.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
        for (at, direction) in &route.unions {
            parent.spawn((
                Mesh3d(sleeve.clone()),
                MeshMaterial3d(union.clone()),
                beam(*at - *direction * 0.009, *at + *direction * 0.009, 1.0),
            ));
        }
        let color = match route.index {
            0 => Color::srgb(0.2, 0.72, 0.76),
            1 => Color::srgb(0.92, 0.61, 0.18),
            _ => Color::srgb(0.70, 0.76, 0.8),
        };
        let handle = materials.add(StandardMaterial {
            base_color: color,
            metallic: 0.35,
            ..default()
        });
        parent.spawn((
            Mesh3d(valve_body.clone()),
            MeshMaterial3d(union.clone()),
            beam(
                route.valve - Vec3::X * 0.022,
                route.valve + Vec3::X * 0.022,
                1.0,
            ),
        ));
        parent.spawn((
            Mesh3d(cylinder.clone()),
            MeshMaterial3d(steel.clone()),
            beam(
                route.valve + Vec3::Z * 0.018,
                route.valve + Vec3::Z * 0.043,
                0.007,
            ),
        ));
        parent.spawn((
            ValveHandle {
                bench,
                index: route.index,
            },
            Mesh3d(cube.clone()),
            MeshMaterial3d(handle),
            Transform::from_translation(route.valve + Vec3::Z * 0.043)
                .with_scale(Vec3::new(0.060, 0.009, 0.012)),
        ));
        let packet_material = materials.add(StandardMaterial {
            unlit: true,
            ..default()
        });
        for phase in [0.0, 0.25, 0.5, 0.75] {
            parent.spawn((
                FlowParticle {
                    bench,
                    index: route.index,
                    path: route.points.clone(),
                    phase,
                },
                Mesh3d(packet.clone()),
                MeshMaterial3d(packet_material.clone()),
                Transform::default(),
                Visibility::Hidden,
            ));
        }
        let start = *route.points.last().unwrap();
        for phase in [0.0, 0.5] {
            parent.spawn((
                SurfaceRipple {
                    bench,
                    index: route.index,
                    start,
                    phase,
                },
                Mesh3d(ripple.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    alpha_mode: AlphaMode::Blend,
                    unlit: true,
                    ..default()
                })),
                Transform::default(),
                Visibility::Hidden,
            ));
        }
        parent.spawn((
            Outlet {
                bench,
                index: route.index,
                start,
            },
            Mesh3d(cylinder.clone()),
            MeshMaterial3d(liquid),
            Transform::default(),
            Visibility::Hidden,
        ));
    }
}

fn animate_outlets(
    benches: Query<&BenchState>,
    liquids: Query<(&InBench, &Container)>,
    mut outlets: Query<(&Outlet, &mut Transform, &mut Visibility), Without<ValveHandle>>,
    mut handles: Query<(&ValveHandle, &mut Transform), Without<Outlet>>,
) {
    for (outlet, mut transform, mut visibility) in &mut outlets {
        let socket = if outlet.index == 2 {
            BenchSocket::Collection
        } else {
            BenchSocket::Reaction
        };
        let receiver = liquids
            .iter()
            .find(|(s, _)| s.bench == outlet.bench && s.socket == socket);
        let active = receiver.is_some()
            && benches
                .get(outlet.bench)
                .is_ok_and(|s| s.flowing[outlet.index].is_positive());
        *visibility = if active {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if let Some((_, container)) = receiver {
            let (_, height, center) = crate::containers::liquid_geometry(container.kind);
            let fraction = (container.solution.total_volume().as_f32()
                / container.kind.capacity().as_f32())
            .clamp(0.0, 1.0);
            let y =
                socket.vessel_offset(container.kind).y + center - height * 0.5 + height * fraction;
            *transform = beam(
                outlet.start,
                Vec3::new(outlet.start.x, y, outlet.start.z),
                0.0045,
            );
        }
    }
    for (handle, mut transform) in &mut handles {
        if let Ok(state) = benches.get(handle.bench) {
            let open = if handle.index == 2 {
                state.collection.running
            } else {
                state.feeds[handle.index].running
            };
            transform.rotation = Quat::from_rotation_z(if open {
                0.0
            } else {
                std::f32::consts::FRAC_PI_2
            });
        }
    }
}

fn animate_surface_ripples(
    time: Res<Time>,
    benches: Query<&BenchState>,
    liquids: Query<(&InBench, &Container)>,
    mut ripples: Query<(
        &mut SurfaceRipple,
        &mut Transform,
        &mut Visibility,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (mut ripple, mut transform, mut visibility, material) in &mut ripples {
        let socket = if ripple.index == 2 {
            BenchSocket::Collection
        } else {
            BenchSocket::Reaction
        };
        let receiver = liquids
            .iter()
            .find(|(s, _)| s.bench == ripple.bench && s.socket == socket);
        let state = benches.get(ripple.bench).ok();
        let active = state.is_some_and(|s| s.flowing[ripple.index].is_positive())
            && receiver.is_some_and(|(_, c)| !c.solution.is_empty());
        *visibility = if active {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let (Some(state), Some((_, container))) = (state, receiver) else {
            continue;
        };
        if !active {
            continue;
        }
        ripple.phase = (ripple.phase
            + time.delta_secs() * (0.7 + state.flowing[ripple.index].as_f32() * 2.0))
            .fract();
        let (radius, height, center) = crate::containers::liquid_geometry(container.kind);
        let at = socket.vessel_offset(container.kind);
        let fill = (container.solution.total_volume().as_f32()
            / container.kind.capacity().as_f32())
        .clamp(0.02, 1.0);
        let offset = Vec2::new(ripple.start.x - at.x, ripple.start.z - at.z).length();
        let spread = (radius - offset).max(0.0) * 0.9 * (0.15 + ripple.phase * 0.85);
        transform.translation = Vec3::new(
            ripple.start.x,
            at.y + center - height * 0.5 + height * fill + 0.0015,
            ripple.start.z,
        );
        transform.scale = Vec3::new(spread, spread * 0.2, spread);
        if let Some(mut material) = materials.get_mut(material) {
            let c = state.flow_colors[ripple.index];
            material.base_color = Color::srgba(
                c[0] * 0.45 + 0.55,
                c[1] * 0.45 + 0.55,
                c[2] * 0.45 + 0.55,
                (1.0 - ripple.phase) * 0.55,
            );
        }
    }
}

fn dress_kits(
    mut commands: Commands,
    added: Query<(Entity, &BenchModuleKit), Added<BenchModuleKit>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (entity, kit) in &added {
        crate::containers::dress_item_visual(
            &mut commands,
            entity,
            meshes.add(Cuboid::new(0.25, 0.12, 0.2)),
            materials.add(StandardMaterial {
                base_color: Color::srgb(0.25, 0.65, 0.7),
                metallic: 0.5,
                ..default()
            }),
            kit.0.label(),
        );
    }
}

fn focus_camera(world: &mut World) {
    use super::ui::{Connector, Contents, InventoryDock, Root, StationCard, UtilityBar};
    let Some(machine) = world
        .query_filtered::<&InteractionMode, With<LocalPlayer>>()
        .iter(world)
        .next()
        .and_then(InteractionMode::claimed_machine)
    else {
        return;
    };
    let Some(bench) = world.get::<Transform>(machine).copied() else {
        return;
    };
    if world.get::<BenchState>(machine).is_none() {
        return;
    }
    let cameras: Vec<_> = world
        .query_filtered::<(Entity, &Camera, &Projection), With<PlayerCamera>>()
        .iter(world)
        .filter_map(|(e, c, p)| {
            let Projection::Perspective(p) = p else {
                return None;
            };
            let scale = c.target_scaling_factor().unwrap_or(1.0)
                * world.get_resource::<UiScale>().map_or(1.0, |s| s.0);
            Some((
                e,
                c.physical_viewport_size()
                    .map_or(Vec2::new(1366.0, 768.0), |s| s.as_vec2())
                    / scale,
                p.fov,
            ))
        })
        .collect();
    let roots: Vec<_> = world
        .query_filtered::<Entity, With<Root>>()
        .iter(world)
        .collect();
    if roots.is_empty() {
        return;
    }
    let cards: Vec<_> = world
        .query::<(Entity, &StationCard, &ComputedNode)>()
        .iter(world)
        .map(|(e, c, n)| (e, c.0, n.size() * n.inverse_scale_factor()))
        .collect();
    let bars: Vec<_> = world
        .query_filtered::<(Entity, &ComputedNode), With<UtilityBar>>()
        .iter(world)
        .map(|(e, n)| (e, n.size() * n.inverse_scale_factor()))
        .collect();
    let docks: Vec<_> = world
        .query_filtered::<(Entity, &ComputedNode), With<InventoryDock>>()
        .iter(world)
        .map(|(e, n)| (e, n.size() * n.inverse_scale_factor()))
        .collect();
    let avoid: Vec<_> = world
        .query_filtered::<(
            Entity,
            &ComputedNode,
            &UiGlobalTransform,
            &Node,
            Option<&Visibility>,
        ), With<crate::ui::projected::AvoidProjected>>()
        .iter(world)
        .filter(|(_, n, _, node, v)| {
            n.size().min_element() > 0.0
                && node.display != Display::None
                && v.is_none_or(|v| *v != Visibility::Hidden)
        })
        .map(|(e, n, t, _, _)| {
            (
                e,
                Rect::from_center_size(
                    t.translation * n.inverse_scale_factor(),
                    n.size() * n.inverse_scale_factor(),
                ),
            )
        })
        .collect();
    let obstacles: Vec<_> = avoid
        .into_iter()
        .filter_map(|(entity, rect)| {
            let mut parent = entity;
            for _ in 0..64 {
                if roots.contains(&parent) {
                    return None;
                }
                let Some(relation) = world.get::<ChildOf>(parent) else {
                    break;
                };
                parent = relation.parent();
            }
            Some(rect)
        })
        .collect();
    let mut kinds = [ContainerKind::LargeBeaker; 4];
    for (s, c) in world.query::<(&InBench, &Container)>().iter(world) {
        if s.bench == machine {
            kinds[s.socket.index()] = c.kind;
        }
    }
    for (camera, viewport, fov) in cameras {
        let widths = super::layout::widths(viewport);
        let mut sizes =
            std::array::from_fn(|i| Vec2::new(widths[i], if i == 2 { 330.0 } else { 260.0 }));
        for (entity, socket, measured) in &cards {
            if measured.y > 0.0 {
                sizes[socket.index()].y = measured.y;
            }
            if let Some(mut node) = world.get_mut::<Node>(*entity) {
                let width = px(widths[socket.index()]);
                if node.width != width {
                    node.width = width;
                }
            }
        }
        let height = super::layout::composition_height(viewport);
        let lists: Vec<_> = world
            .query_filtered::<Entity, With<Contents>>()
            .iter(world)
            .collect();
        for entity in lists {
            if let Some(mut node) = world.get_mut::<Node>(entity) {
                if node.height != px(height) {
                    node.height = px(height);
                }
            }
        }
        let bar_height = bars.first().map_or(44.0, |(_, s)| s.y.max(44.0));
        let mut bar_width = (viewport.x - 32.0).min(760.0);
        for obstacle in &obstacles {
            if obstacle.min.y < 12.0 + bar_height
                && obstacle.max.y > 12.0
                && obstacle.min.x > viewport.x * 0.5
            {
                bar_width = bar_width.min(obstacle.min.x - 28.0);
            }
        }
        let bar = Rect::from_corners(
            Vec2::new(16.0, 12.0),
            Vec2::new(16.0 + bar_width, 12.0 + bar_height),
        );
        let dock_width = (viewport.x - 32.0).min(920.0);
        let dock_height = docks.first().map_or(116.0, |(_, s)| s.y.max(116.0));
        let dock_left = (viewport.x - dock_width) * 0.5;
        let dock = Rect::from_corners(
            Vec2::new(dock_left, viewport.y - 12.0 - dock_height),
            Vec2::new(dock_left + dock_width, viewport.y - 12.0),
        );
        for (entity, _) in &bars {
            position_ui(world, *entity, bar, false);
        }
        for (entity, _) in &docks {
            position_ui(world, *entity, dock, false);
        }
        let fitted = super::layout::fit(viewport, fov, sizes, kinds, bar, dock, &obstacles)
            // Oversized modal overlays may occupy the whole screen. Retain a
            // usable underlying bench layout while that higher layer is open.
            .or_else(|| super::layout::fit(viewport, fov, sizes, kinds, bar, dock, &[]));
        let Some(fitted) = fitted else { continue };
        if let Some(mut transform) = world.get_mut::<Transform>(camera) {
            *transform = Transform {
                translation: bench.translation + bench.rotation * fitted.camera.translation,
                rotation: bench.rotation * fitted.camera.rotation,
                ..default()
            };
        }
        for (entity, socket, _) in &cards {
            position_ui(world, *entity, fitted.cards[socket.index()], false);
        }
        let connectors: Vec<_> = world
            .query::<(Entity, &Connector)>()
            .iter(world)
            .map(|(e, c)| (e, c.0, c.1))
            .collect();
        for (entity, socket, segment) in connectors {
            let i = socket.index();
            position_ui(
                world,
                entity,
                super::layout::connector(fitted.vessels[i], fitted.cards[i], segment),
                true,
            );
        }
    }
}

fn position_ui(world: &mut World, entity: Entity, rect: Rect, height: bool) {
    let Some(mut node) = world.get_mut::<Node>(entity) else {
        return;
    };
    let mut next = node.clone();
    next.left = px(rect.min.x);
    next.top = px(rect.min.y);
    next.bottom = Val::Auto;
    next.width = px(rect.width());
    if height {
        next.height = px(rect.height().max(1.0));
    }
    if *node != next {
        *node = next;
    }
}

fn align_vessels(
    benches: Query<&Transform, (With<BenchState>, Without<InBench>)>,
    mut vessels: Query<(&InBench, &Container, &mut Transform), Without<BenchState>>,
) {
    for (s, c, mut t) in &mut vessels {
        if let Ok(b) = benches.get(s.bench) {
            let wanted = b.translation + b.rotation * s.socket.vessel_offset(c.kind);
            if t.translation != wanted {
                t.translation = wanted;
            }
        }
    }
}

fn animate_flow_particles(
    time: Res<Time>,
    benches: Query<&BenchState>,
    mut particles: Query<(
        &mut FlowParticle,
        &mut Transform,
        &mut Visibility,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (mut p, mut transform, mut visibility, material) in &mut particles {
        let Ok(state) = benches.get(p.bench) else {
            continue;
        };
        let amount = state.flowing[p.index];
        *visibility = if amount.is_positive() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if !amount.is_positive() {
            continue;
        }
        p.phase = (p.phase + time.delta_secs() * (0.2 + amount.as_f32() * 2.0)).fract();
        transform.translation = super::piping::at_fraction(&p.path, p.phase);
        if let Some(mut material) = materials.get_mut(material) {
            let c = state.flow_colors[p.index];
            material.base_color = Color::srgb(
                (c[0] + 0.2).min(1.0),
                (c[1] + 0.2).min(1.0),
                (c[2] + 0.2).min(1.0),
            );
        }
    }
}

/// The table model is shared with scenery. Clear only its nonfunctional tools
/// when it is an operational bench; keep the source asset and other instances.
fn clear_decorative_tools(
    mut commands: Commands,
    nodes: Query<(Entity, &Name), Added<Name>>,
    parents: Query<&ChildOf>,
    benches: Query<(), With<BenchState>>,
) {
    for (entity, name) in &nodes {
        if !name
            .as_str()
            .starts_with("DEC_ChemCleanWorkbench__Tool_Tray")
            && !name
                .as_str()
                .starts_with("DEC_ChemCleanWorkbench__Tray_Tool_")
        {
            continue;
        }
        let mut parent = entity;
        for _ in 0..64 {
            if benches.contains(parent) {
                commands.entity(entity).insert(Visibility::Hidden);
                break;
            }
            let Ok(next) = parents.get(parent) else { break };
            parent = next.parent();
        }
    }
}
