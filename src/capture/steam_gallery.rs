//! Steam gallery views in a disposable station session.
//! cargo run -- --solo --asset-tour target/steam-gallery --steam-gallery
use super::asset_tour::AssetTour;
use crate::{
    bench::{BenchSocket, InBench},
    body::Bloodstream,
    chem_data::ChemDb,
    containers::{Container, ContainerKind, HeldBy, InSlot},
    crew::{appearance::CrewSpecies, CrewAppearance, CrewMember, BODY_OFFSET},
    hazards::{spawn_smoke, SmokeKind},
    interaction::InteractionMode,
    lab::{MachineSpotId, MapReady},
    machines::{Buffer, Machine},
    orders::Shift,
    player::{LocalPlayer, EYE_HEIGHT},
    session::SessionKind,
    AppState,
};
use bevy::prelude::*;
use chem_sim::{Solution, StatusKind, Units};

#[derive(Resource, Default)]
pub(super) struct SteamGallery {
    pub(super) figure: Option<Vec3>,
}

#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct GalleryUpdate;

#[derive(Component)]
struct Staged;

pub(super) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("bench-shift", [4.65, 1.63, -0.40], [1.67, 1.05, -2.72]),
    ("mixing-hall", [-0.22, 1.70, -0.13], [1.92, 1.10, -3.45]),
    ("packaging", [10.58, 1.62, -3.08], [10.50, 1.00, -0.97]),
    ("delivery-window", [4.00, 1.72, -0.30], [4.12, 1.43, 3.22]),
    ("bench-controls", [1.98, 1.68, -3.71], [1.98, 1.00, -2.15]),
    ("smoke-in-the-lab", [5.60, 1.67, -0.84], [2.18, 1.07, -2.85]),
    (
        "reaction-bay-fire",
        [-8.94, 1.64, -2.32],
        [-11.84, 0.73, -3.64],
    ),
    ("hallucination", [4.46, 1.67, -0.15], [1.90, 1.26, -3.55]),
    (
        "hallucination-side",
        [5.05, 1.67, -0.85],
        [0.10, 1.14, -2.25],
    ),
];

pub(super) fn register(app: &mut App) {
    if !std::env::args().any(|argument| argument == "--steam-gallery") {
        return;
    }
    app.init_resource::<SteamGallery>().add_systems(
        Update,
        (stage, look_for_figure)
            .chain()
            .in_set(GalleryUpdate)
            .after(crate::bench::ensure_fixed_vessels)
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<AssetTour>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

pub(super) fn show_hud(index: usize) -> bool {
    matches!(index, 2 | 3 | 4 | 7)
}

pub(super) fn is_hallucination(index: usize) -> bool {
    matches!(index, 7 | 8)
}

fn look_for_figure(
    tour: Res<AssetTour>,
    mut gallery: ResMut<SteamGallery>,
    models: Query<(&Name, &Transform, &Visibility)>,
) {
    gallery.figure = (tour.shot == 8)
        .then(|| {
            models.iter().find_map(|(name, transform, visibility)| {
                (name.as_str() == "Hallucinated figure" && *visibility != Visibility::Hidden)
                    .then_some(transform.translation)
            })
        })
        .flatten();
}

pub(super) fn peripheral_aim(eye: Vec3, aim: Vec3, figure: Vec3) -> Vec3 {
    // The game fades the figure when looked at directly. Give it room in the
    // frame while still looking past it.
    let from_eye = (figure - eye).with_y(0.0);
    let offset = Quat::from_rotation_y(28.0_f32.to_radians());
    let left = offset * from_eye;
    let right = offset.inverse() * from_eye;
    let forward = aim - eye;
    let framed = if left.dot(forward) > right.dot(forward) {
        left
    } else {
        right
    };
    eye + framed.with_y(forward.y)
}

fn actor(
    commands: &mut Commands,
    name: &str,
    role: &str,
    species: CrewSpecies,
    x: f32,
    z: f32,
    toward: Vec3,
) {
    let at = Vec3::new(x, BODY_OFFSET, z);
    let offset = toward - at;
    commands.spawn((
        Staged,
        CrewMember {
            name: name.into(),
            role: role.into(),
        },
        CrewAppearance {
            species,
            ..default()
        },
        Transform::from_translation(at)
            .with_rotation(Quat::from_rotation_y(offset.x.atan2(offset.z))),
        Visibility::default(),
        crate::until_we_leave_the_lab(),
    ));
}

fn stage(
    mut commands: Commands,
    tour: Res<AssetTour>,
    db: Res<ChemDb>,
    mut shift: ResMut<Shift>,
    mut active: Local<Option<usize>>,
    previous: Query<Entity, With<Staged>>,
    mut local: Query<
        (
            Entity,
            &mut Transform,
            &mut InteractionMode,
            &mut Bloodstream,
        ),
        With<LocalPlayer>,
    >,
    mut machines: Query<
        (Entity, &MachineSpotId, &mut Machine, Option<&mut Buffer>),
        Without<LocalPlayer>,
    >,
    mut bench_vessels: Query<(&InBench, &mut Container)>,
) {
    let index = tour.shot.min(tour.saved);
    let Some(&(_, eye, _)) = VIEWS.get(index) else {
        return;
    };
    if *active == Some(index) {
        return;
    }
    let Ok((player, mut position, mut mode, mut blood)) = local.single_mut() else {
        return;
    };
    if active.replace(index) == Some(4) {
        for (slot, mut vessel) in &mut bench_vessels {
            if slot.socket.is_feed() {
                vessel.solution.clear();
            }
        }
    }
    for entity in &previous {
        commands.entity(entity).try_despawn();
    }
    *mode = InteractionMode::Roaming;
    shift.accepting_orders = true;
    let eye = Vec3::from(eye);
    position.translation = Vec3::new(eye.x, EYE_HEIGHT, eye.z);
    // These views sit at the player eye. The detached camera normally shows
    // the local avatar, whose head would otherwise cover the shot.
    commands.entity(player).insert(Visibility::Hidden);

    for (entity, id, mut machine, buffer) in &mut machines {
        if machine.in_use_by == Some(player) {
            machine.in_use_by = None;
        }
        let use_machine = match index {
            2 => id.0 == "packager.main",
            4 => id.0 == "bench.main",
            _ => false,
        };
        if use_machine {
            machine.in_use_by = Some(player);
            *mode = InteractionMode::UsingMachine(entity);
            if index == 2 {
                if let Some(mut buffer) = buffer {
                    buffer.0.clear();
                    let _ = buffer.0.add(db.reagent("kelotane"), Units::whole(62));
                }
                let mut glass = Container::new(ContainerKind::LargeBeaker);
                let _ = glass.solution.add(db.reagent("kelotane"), Units::whole(44));
                commands.spawn((
                    Staged,
                    glass,
                    InSlot(entity),
                    Transform::default(),
                    crate::until_we_leave_the_lab(),
                ));
            } else {
                for (slot, mut feed) in bench_vessels
                    .iter_mut()
                    .filter(|(slot, _)| slot.bench == entity)
                {
                    let reagent = match slot.socket {
                        BenchSocket::FeedA => "carbon",
                        BenchSocket::FeedB => "silicon",
                        _ => continue,
                    };
                    feed.solution.clear();
                    let _ = feed.solution.add(db.reagent(reagent), Units::whole(20));
                }
                commands.spawn((
                    Staged,
                    Container::new(ContainerKind::Beaker),
                    InBench {
                        bench: entity,
                        socket: BenchSocket::Collection,
                    },
                    Transform::default(),
                    crate::until_we_leave_the_lab(),
                ));
            }
        }
    }

    match index {
        0 | 1 => {
            actor(
                &mut commands,
                "Brine chemist",
                "Chemistry",
                CrewSpecies::Brine,
                1.23,
                -3.13,
                eye,
            );
            actor(
                &mut commands,
                "Veil chemist",
                "Chemistry",
                CrewSpecies::Veil,
                2.96,
                -3.55,
                eye,
            );
        }
        3 => {
            actor(
                &mut commands,
                "Ward nurse",
                "Medical",
                CrewSpecies::Brine,
                4.09,
                2.98,
                eye,
            );
            actor(
                &mut commands,
                "Station technician",
                "Engineering",
                CrewSpecies::Cairn,
                5.10,
                4.02,
                eye,
            );
            let mut bottle = Container::new(ContainerKind::Bottle);
            let _ = bottle
                .solution
                .add(db.reagent("kelotane"), Units::whole(12));
            commands.spawn((
                Staged,
                bottle,
                HeldBy(player),
                Transform::default(),
                crate::until_we_leave_the_lab(),
            ));
        }
        5 => {
            let cloud = spawn_smoke(
                &mut commands,
                SmokeKind::Obscurant,
                1.9,
                Solution::new(Units::whole(1)),
                None,
                Vec3::new(1.95, 0.75, -2.95),
            );
            if let Some(entity) = cloud {
                commands.entity(entity).insert(Staged);
            }
            actor(
                &mut commands,
                "Crew in the lab",
                "Chemistry",
                CrewSpecies::Cairn,
                3.15,
                -2.40,
                eye,
            );
        }
        6 => {
            let mut solution = Solution::new(Units::whole(60));
            let _ = solution.add(db.reagent("phlogiston"), Units::whole(40));
            if let Some(entity) = crate::chem_world::spawn_puddle(
                &mut commands,
                solution,
                Vec3::new(-11.7, 0.02, -3.57),
                None,
            ) {
                commands.entity(entity).insert(Staged);
            }
        }
        7 | 8 => {
            blood.0.add_status(StatusKind::Hallucinating, 60.0, 3.0);
            blood.0.add_status(StatusKind::Euphoric, 60.0, 1.3);
            if index == 7 {
                commands.spawn((
                    Staged,
                    Container::new(ContainerKind::Beaker),
                    Transform::from_xyz(2.82, 1.14, -2.14),
                    crate::until_we_leave_the_lab(),
                ));
            }
        }
        _ => {}
    }
}
