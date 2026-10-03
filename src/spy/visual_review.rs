//! Disposable capture of the production Spy models and public state changes.
use super::*;
use crate::{capture::asset_tour::AssetTour, session::SessionKind};

#[derive(Resource, Default)]
pub(crate) struct SpyReview {
    pub ready: bool,
    shot: Option<usize>,
}

pub(super) fn register(app: &mut App) {
    if crate::capture::asset_tour::output_directory().is_none()
        || !std::env::args().any(|arg| arg == "--spy-tour")
    {
        return;
    }
    app.init_resource::<SpyReview>().add_systems(
        Update,
        (
            seed,
            dress_spy_devices,
            dress_cartridges,
            dress_carried_cartridges,
        )
            .chain()
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<AssetTour>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

fn seed(
    mut commands: Commands,
    tour: Res<AssetTour>,
    mut review: ResMut<SpyReview>,
    mut devices: Query<&mut SpyDevice>,
) {
    if !review.ready {
        for (device, at) in [
            (
                SpyDevice::Locker {
                    holds_cartridge: true,
                },
                Vec3::new(-2.0, 0.6, -0.5),
            ),
            (
                SpyDevice::Tamper(TamperState::Installing),
                Vec3::new(-1.15, 0.1, -0.3),
            ),
            (
                SpyDevice::Crate(CrateState::Tagged),
                Vec3::new(-2.9, 0.25, -0.4),
            ),
        ] {
            commands.spawn((
                device,
                Transform::from_translation(at),
                Visibility::Inherited,
                crate::until_we_leave_the_lab(),
            ));
        }
        commands.spawn((
            AssayCartridge { campaign: 0 },
            Transform::from_xyz(-2.0, 0.1, 0.4),
            Visibility::Inherited,
            crate::until_we_leave_the_lab(),
        ));
        review.ready = true;
        return;
    }
    if review.shot == Some(tour.shot) {
        return;
    }
    review.shot = Some(tour.shot);
    for mut device in &mut devices {
        *device = match *device {
            SpyDevice::Locker { .. } => SpyDevice::Locker {
                holds_cartridge: tour.shot == 0,
            },
            SpyDevice::Tamper(_) => SpyDevice::Tamper(if tour.shot < 2 {
                TamperState::Armed
            } else {
                TamperState::Cut
            }),
            SpyDevice::Crate(_) => SpyDevice::Crate(if tour.shot < 2 {
                CrateState::Tagged
            } else {
                CrateState::Searched
            }),
        };
    }
}

pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("spy-locker-full", [-2.4, 1.4, 1.8], [-2.0, 0.6, -0.4]),
    ("spy-locker-empty", [-2.4, 1.4, 1.8], [-2.0, 0.6, -0.4]),
    ("spy-cut-open", [-2.4, 1.4, 1.8], [-2.0, 0.6, -0.4]),
    ("spy-cut-close", [-1.25, 0.45, 0.2], [-1.15, 0.1, -0.3]),
];
