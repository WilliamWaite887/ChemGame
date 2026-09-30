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
        (seed, dress_devices, refresh_devices, dress_warnings)
            .chain()
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<AiReview>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

fn seed(
    mut commands: Commands,
    spots: Res<CrisisSpots>,
    mut review: ResMut<AiReview>,
    tour: Res<crate::capture::asset_tour::AssetTour>,
    mut devices: Query<&mut AiDevice>,
    warnings: Query<Entity, With<AiWarning>>,
) {
    if !review.ready {
        if spots.get(CORE).is_none()
            || spots.get("ai.terminal.engineering").is_none()
            || spots.get("ai.vent.engineering").is_none()
            || spots.get(MONITOR).is_none()
        {
            return;
        }
        let mut fixtures: Vec<(&str, Transform)> = [CORE, MONITOR]
            .into_iter()
            .filter_map(|id| spots.get(id).map(|at| (id, at)))
            .collect();
        fixtures.extend(spots.with_prefix(TERMINALS));
        fixtures.extend(spots.with_prefix(VENTS));
        for (spot, at) in fixtures {
            commands.spawn((
                AiDevice {
                    spot: spot.into(),
                    role: DeviceRole::of_spot(spot).unwrap(),
                    rogue: false,
                    isolated: false,
                    exposed: false,
                    broken: false,
                    damage: 0,
                    charging: false,
                },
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
    for mut device in &mut devices {
        device.rogue = tour.shot > 0;
        device.exposed = device.role == DeviceRole::Core && (2..=5).contains(&tour.shot);
        device.damage = if device.role == DeviceRole::Core {
            match tour.shot {
                3 => 1,
                4.. => REQUIRED_STRIKES,
                _ => 0,
            }
        } else {
            0
        };
        device.broken = device.damage == REQUIRED_STRIKES;
        device.isolated = match device.role {
            DeviceRole::Core => tour.shot >= 5,
            DeviceRole::Terminal => tour.shot == 8,
            DeviceRole::Vent => tour.shot == 10,
            DeviceRole::Monitor => false,
        };
        device.charging = (device.role == DeviceRole::Terminal && tour.shot == 7)
            || (device.role == DeviceRole::Vent && tour.shot == 9);
        if tour.shot == 6 && device.role == DeviceRole::Terminal {
            device.rogue = false;
        }
    }
    for entity in &warnings {
        commands.entity(entity).despawn();
    }
    let warning = match tour.shot {
        7 => Some((0, Vec3::new(-94.5, 0.04, 28.7), Quat::IDENTITY)),
        9 => Some((1, Vec3::new(-67.5, 1.65, 18.25), Quat::IDENTITY)),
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

pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("ai-core-idle", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-core-energized", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-core-disrupted", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-core-partial", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-core-broken", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-core-isolated", [-84.2, 1.65, 21.2], [-85.0, 1.2, 19.0]),
    ("ai-terminal-idle", [-94.3, 1.65, 29.7], [-95.0, 1.0, 27.5]),
    (
        "ai-terminal-charging",
        [-94.3, 1.65, 29.7],
        [-95.0, 1.0, 27.5],
    ),
    (
        "ai-terminal-isolated",
        [-94.3, 1.65, 29.7],
        [-95.0, 1.0, 27.5],
    ),
    ("ai-vent-charging", [-66.8, 1.65, 18.9], [-67.5, 1.0, 16.5]),
    ("ai-vent-isolated", [-66.8, 1.65, 18.9], [-67.5, 1.0, 16.5]),
    ("ai-monitor-active", [-74.0, 1.65, 27.6], [-75.0, 1.1, 25.0]),
];
