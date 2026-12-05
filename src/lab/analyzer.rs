//! Local instrument lighting and readout on the authored Sample Analyzer.

use super::{MachineDressed, CABINET};
use crate::analysis_reports::AnalyzerSnapshot;
use crate::containers::{Container, InSlot};
use crate::machines::{HplcReport, Machine, MachineKind};
use bevy::{light::NotShadowCaster, prelude::*};

// These match the screen and scan-origin sockets on the station kit GLB.
const SCREEN: Vec3 = Vec3::new(0.36, 0.58, 0.506);
const SCAN_ORIGIN: Vec3 = Vec3::new(-0.16, 1.20, 0.04);
const SWEEP_SECONDS: f32 = 0.60;
const BANDS: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lighting {
    Idle,
    Loaded,
    Sweeping,
    Locked,
}

impl Lighting {
    fn light(self) -> (Color, LinearRgba, f32) {
        let (r, g, b, power, lumens) = match self {
            Self::Idle => (0.33, 0.59, 0.56, 0.3, 60.0),
            Self::Loaded => (0.35, 0.89, 0.70, 1.1, 480.0),
            Self::Sweeping => (0.52, 1.0, 0.92, 2.0, 1050.0),
            Self::Locked => (0.96, 0.53, 0.19, 0.7, 120.0),
        };
        (
            Color::srgb(r, g, b),
            LinearRgba::new(r * power, g * power, b * power, 1.0),
            lumens,
        )
    }
}

#[derive(Component)]
pub(super) struct AnalyzerDisplay {
    bands: [Entity; BANDS],
    sweep: Entity,
    lamp: Entity,
    signal: Handle<StandardMaterial>,
    lighting: Lighting,
    sweep_left: f32,
}

#[allow(clippy::type_complexity)]
pub(super) fn show_analyzers(
    mut commands: Commands,
    time: Res<Time>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut machines: Query<
        (
            Entity,
            &Machine,
            Option<Ref<AnalyzerSnapshot>>,
            Option<Ref<HplcReport>>,
            Option<&mut AnalyzerDisplay>,
        ),
        With<MachineDressed>,
    >,
    loaded: Query<(&InSlot, &Container)>,
    mut parts: Query<(&mut Transform, &mut Visibility)>,
    mut lamps: Query<&mut PointLight>,
) {
    let (Some(mut meshes), Some(mut materials)) = (meshes, materials) else {
        return;
    };
    for (machine, state, scan, pass, display) in &mut machines {
        if state.kind != MachineKind::Analyzer {
            continue;
        }
        let Some(mut display) = display else {
            let display = build(&mut commands, machine, &mut meshes, &mut materials);
            commands.entity(machine).insert(display);
            continue;
        };
        let sample = loaded
            .iter()
            .find_map(|(slot, container)| (slot.0 == machine).then_some(&container.solution));
        let locked = state.disabled_for > 0.0;
        if locked || sample.is_none() {
            display.sweep_left = 0.0;
        } else if scan.is_some_and(|scan| scan.is_changed())
            || pass.is_some_and(|pass| pass.is_changed())
        {
            display.sweep_left = SWEEP_SECONDS;
        } else if display.sweep_left > 0.0 {
            display.sweep_left = (display.sweep_left - time.delta_secs()).max(0.0);
        }

        let lighting = if locked {
            Lighting::Locked
        } else if display.sweep_left > 0.0 {
            Lighting::Sweeping
        } else if sample.is_some() {
            Lighting::Loaded
        } else {
            Lighting::Idle
        };
        if display.lighting != lighting {
            display.lighting = lighting;
            let (color, emissive, intensity) = lighting.light();
            if let Some(mut material) = materials.get_mut(&display.signal) {
                material.base_color = color;
                material.emissive = emissive;
            }
            if let Ok(mut lamp) = lamps.get_mut(display.lamp) {
                lamp.color = color;
                lamp.intensity = intensity;
            }
        }

        let mut shares = [0.0; BANDS];
        if let Some(sample) = sample.filter(|sample| !locked && !sample.is_empty()) {
            let total = sample.total_volume().as_f32();
            for (index, (_, amount)) in sample.iter().enumerate() {
                shares[index.min(BANDS - 1)] += amount.as_f32() / total;
            }
        }
        for (entity, share) in display.bands.into_iter().zip(shares) {
            if let Ok((mut transform, mut visible)) = parts.get_mut(entity) {
                if share > 0.0 {
                    let height = 0.018 + share * 0.153;
                    if transform.scale.y != height {
                        transform.scale.y = height;
                        transform.translation.y = SCREEN.y - 0.086 + height * 0.5;
                    }
                    visible.set_if_neq(Visibility::Inherited);
                } else {
                    visible.set_if_neq(Visibility::Hidden);
                }
            }
        }
        if let Ok((mut transform, mut visible)) = parts.get_mut(display.sweep) {
            if display.sweep_left > 0.0 {
                transform.translation.y =
                    SCAN_ORIGIN.y - 0.11 + 0.55 * display.sweep_left / SWEEP_SECONDS;
                visible.set_if_neq(Visibility::Inherited);
            } else {
                visible.set_if_neq(Visibility::Hidden);
            }
        }
    }
}

fn build(
    commands: &mut Commands,
    machine: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) -> AnalyzerDisplay {
    let cube = meshes.add(Cuboid::from_length(1.0));
    let (color, emissive, intensity) = Lighting::Idle.light();
    let signal = materials.add(StandardMaterial {
        base_color: color,
        emissive,
        ..default()
    });
    let screen = materials.add(Color::srgb(0.034, 0.060, 0.070));
    let sweep_material = materials.add(StandardMaterial {
        base_color: Color::srgba(0.28, 0.95, 0.81, 0.35),
        emissive: LinearRgba::new(0.2, 1.2, 0.84, 1.0),
        alpha_mode: AlphaMode::Add,
        ..default()
    });

    // Match the authored visual's floor origin relative to the collider center.
    let parent = commands
        .spawn((
            Name::new("Analyzer instruments"),
            Transform::from_xyz(0.0, -CABINET.y * 0.5, 0.0),
            Visibility::Inherited,
            ChildOf(machine),
        ))
        .id();
    commands.spawn((
        Mesh3d(cube.clone()),
        MeshMaterial3d(screen),
        Transform::from_translation(SCREEN).with_scale(Vec3::new(0.425, 0.253, 0.007)),
        NotShadowCaster,
        ChildOf(parent),
    ));
    for (at, size) in [
        (
            SCREEN + Vec3::new(0.17, 0.069, 0.006),
            Vec3::new(0.024, 0.021, 0.007),
        ),
        (
            SCREEN + Vec3::new(-0.021, -0.088, 0.006),
            Vec3::new(0.325, 0.004, 0.007),
        ),
        (
            Vec3::new(SCAN_ORIGIN.x, 1.488, 0.326),
            Vec3::new(0.49, 0.016, 0.014),
        ),
    ] {
        commands.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(signal.clone()),
            Transform::from_translation(at).with_scale(size),
            NotShadowCaster,
            ChildOf(parent),
        ));
    }
    let bands = std::array::from_fn(|index| {
        commands
            .spawn((
                Mesh3d(cube.clone()),
                MeshMaterial3d(signal.clone()),
                Transform::from_translation(
                    SCREEN + Vec3::new(-0.159 + 0.046 * index as f32, 0.0, 0.008),
                )
                .with_scale(Vec3::new(0.021, 0.0, 0.005)),
                Visibility::Hidden,
                NotShadowCaster,
                ChildOf(parent),
            ))
            .id()
    });
    let sweep = commands
        .spawn((
            Mesh3d(meshes.add(Cylinder::new(0.19, 0.008))),
            MeshMaterial3d(sweep_material),
            Transform::from_translation(SCAN_ORIGIN),
            Visibility::Hidden,
            NotShadowCaster,
            ChildOf(parent),
        ))
        .id();
    let lamp = commands
        .spawn((
            PointLight {
                color,
                intensity,
                range: 0.70,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_xyz(SCAN_ORIGIN.x, 1.54, 0.18),
            ChildOf(parent),
        ))
        .id();
    AnalyzerDisplay {
        bands,
        sweep,
        lamp,
        signal,
        lighting: Lighting::Idle,
        sweep_left: 0.0,
    }
}
