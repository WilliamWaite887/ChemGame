//! Disposable real-map captures of the production equipment dressing.
//! --solo --asset-tour target/rogue-ai-review --ai-tour
use super::*;
use crate::{session::SessionKind, AppState};

#[derive(Resource, Default)]
pub(crate) struct AiReview {
    pub ready: bool,
    last_shot: Option<usize>,
}

pub(super) fn register(app: &mut App) {
    if crate::capture::asset_tour::output_directory().is_none()
        || !std::env::args().any(|arg| arg == "--ai-tour")
    {
        return;
    }
    app.init_resource::<AiReview>().add_systems(
        Update,
        (
            seed,
            dress_devices,
            refresh_devices,
            dress_warnings,
            animate_warnings,
        )
            .chain()
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<AiReview>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

/// The fixtures each shot is about, by spot.
const BRIDGE_TERMINAL: &str = "ai.terminal.bridge";
const BRIDGE_VENT: &str = "ai.vent.bridge_mid";

fn seed(
    mut commands: Commands,
    spots: Res<CrisisSpots>,
    mut review: ResMut<AiReview>,
    tour: Res<crate::capture::asset_tour::AssetTour>,
    mut devices: Query<&mut AiDevice>,
    warnings: Query<Entity, With<AiWarning>>,
) {
    if !review.ready {
        let ids: Vec<(&str, Transform)> = spots
            .with_prefix("ai.")
            .into_iter()
            .filter(|(id, _)| DeviceRole::of_spot(id).is_some())
            .collect();
        if spots.get(CORE).is_none() || spots.get(BRIDGE_TERMINAL).is_none() {
            return;
        }
        for (spot, at) in ids {
            commands.spawn((
                AiDevice::idle(spot, DeviceRole::of_spot(spot).unwrap()),
                at,
                Visibility::default(),
                crate::until_we_leave_the_lab(),
            ));
        }
        review.ready = true;
        return;
    }
    if review.last_shot == Some(tour.shot) {
        return;
    }
    review.last_shot = Some(tour.shot);
    let shot = tour.shot;
    for mut device in &mut devices {
        let core = device.role == DeviceRole::Core;
        device.rogue = shot > 0 && shot != 6;
        device.damage = if core {
            match shot {
                2 => 1,
                3 => 2,
                4.. => 3,
                _ => 0,
            }
        } else {
            0
        };
        device.exposed = core && shot == 3;
        device.broken = core && (4..=5).contains(&shot);
        device.isolated = core && shot == 5;
        device.charging = (device.spot == BRIDGE_TERMINAL && shot == 7)
            || (device.spot == BRIDGE_VENT && shot == 8);
        device.glitch = shot == 6;
    }
    for entity in &warnings {
        commands.entity(entity).despawn();
    }
    let lane_center = spots
        .get(BRIDGE_VENT)
        .map(|at| attacks::emitter(at) + at.rotation * Vec3::Z * 1.75);
    let warning = match shot {
        7 => Some((0, Vec3::new(-54.25, 0.04, 8.2), Quat::IDENTITY)),
        8 => lane_center.map(|at| {
            (
                1,
                Vec3::new(at.x, 0.65, at.z),
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )
        }),
        11 => spots.get(CORE).map(|at| {
            (
                HEAT_WARNING,
                at.translation - Vec3::Y * 0.91,
                Quat::IDENTITY,
            )
        }),
        _ => None,
    };
    if let Some((kind, at, rotation)) = warning {
        commands.spawn((
            AiWarning {
                campaign: 0,
                kind,
                target: at.to_array(),
            },
            Transform::from_translation(at).with_rotation(rotation),
            Visibility::default(),
            crate::until_we_leave_the_lab(),
        ));
    }
}

/// Eye-height poses in game coordinates (x = -map y / 40, z = -map x / 40).
pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("ai-core-idle", [-78.75, 1.65, 5.0], [-81.75, 1.2, 2.35]),
    ("ai-core-rogue", [-78.75, 1.65, 5.0], [-81.75, 1.2, 2.35]),
    ("ai-core-purge-1", [-78.75, 1.65, 5.0], [-81.75, 1.2, 2.35]),
    (
        "ai-core-shield-down",
        [-78.75, 1.65, 5.0],
        [-81.75, 1.2, 2.35],
    ),
    ("ai-core-purged", [-78.75, 1.65, 5.0], [-81.75, 1.2, 2.35]),
    ("ai-core-isolated", [-78.75, 1.65, 5.0], [-81.75, 1.2, 2.35]),
    ("ai-lab-terminal", [-2.5, 1.65, -0.5], [-7.375, 1.2, -0.5]),
    (
        "ai-bridge-terminal-charging",
        [-54.25, 1.65, 6.5],
        [-54.25, 1.1, 9.875],
    ),
    (
        "ai-bridge-vent-charging",
        [-77.5, 1.65, 3.6],
        [-83.4, 0.6, 5.0],
    ),
    ("ai-lab-camera", [-1.0, 1.65, -1.5], [-7.375, 2.5, -5.375]),
    (
        "ai-air-handler",
        [-60.25, 1.65, 19.5],
        [-60.25, 1.0, 15.125],
    ),
    ("ai-core-heat", [-77.5, 2.4, 5.5], [-81.75, 0.4, 2.35]),
];
