//! Disposable renderer acceptance fixture: --solo --asset-tour <dir> --cult-polish-tour.
//! Stages public state, not career progression or combat. Never writes a save.
use crate::cult::presentation::{RitualPhase, RitualPresentation};
use bevy::prelude::*;
use chem_sim::Units;

pub(super) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("cult-hud-normal", [-26.5, 1.7, 48.9], [-25.4, 0.8, 50.0]),
    (
        "cult-hud-amber-reference",
        [-26.5, 1.7, 48.9],
        [-25.4, 0.8, 50.0],
    ),
    (
        "cult-hud-red-machine",
        [-26.5, 1.7, 48.9],
        [-25.4, 0.8, 50.0],
    ),
    (
        "cult-hud-urgent-radio",
        [-26.5, 1.7, 48.9],
        [-25.4, 0.8, 50.0],
    ),
    ("cult-hud-resolved", [-26.5, 1.7, 48.9], [-25.4, 0.8, 50.0]),
];

pub(super) fn register(app: &mut App) {
    if !std::env::args().any(|arg| arg == "--cult-polish-tour") {
        return;
    }
    app.add_systems(
        Update,
        stage
            .after(crate::cult::presentation::sync_presentation)
            .before(crate::ui::cult::sync_hud)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(resource_exists::<crate::lab::MapReady>)
            .run_if(resource_exists::<super::asset_tour::AssetTour>)
            .run_if(|kind: Res<crate::session::SessionKind>| {
                *kind == crate::session::SessionKind::Trailer
            }),
    );
}

fn stage(
    mut commands: Commands,
    tour: Res<super::asset_tour::AssetTour>,
    mut previous: Local<Option<usize>>,
    mut public: Query<(Entity, &mut RitualPresentation)>,
    mut modes: Query<&mut crate::interaction::InteractionMode, With<crate::player::LocalPlayer>>,
    machines: Query<(Entity, &crate::machines::Machine)>,
    mut radio: ResMut<crate::radio::RadioLog>,
    mut windows: Query<&mut Window>,
) {
    let shot = tour.shot.min(tour.saved);
    if *previous == Some(shot) {
        return;
    }
    *previous = Some(shot);
    if shot == 0 {
        if let Ok(width) = std::env::var("CHEMGAME_CULT_REVIEW_WIDTH")
            .unwrap_or_else(|_| "1280".into())
            .parse::<u32>()
        {
            if let Ok(mut window) = windows.single_mut() {
                window
                    .resolution
                    .set_physical_resolution(width, width * 9 / 16);
            }
        }
    }
    if shot >= 4 {
        for (entity, _) in &public {
            commands.entity(entity).despawn();
        }
    } else {
        let seconds = [94, 60, 30, 10][shot];
        let treated = [7, 12, 25, 38][shot];
        let state = RitualPresentation {
            campaign: crate::arc::CampaignId(1),
            phase: RitualPhase::Finale,
            seconds_left: seconds,
            treated: Units::whole(treated),
            needed: Units::whole(40),
        };
        if let Ok((_, mut current)) = public.single_mut() {
            *current = state;
        } else {
            commands.spawn((
                state,
                Transform::from_xyz(-25.4, 1.0, 50.0),
                crate::until_we_leave_the_lab(),
            ));
        }
    }
    for mut mode in &mut modes {
        *mode = if shot == 1 {
            crate::interaction::InteractionMode::ReadingBook(None)
        } else if shot == 2 {
            machines
                .iter()
                .find(|(_, machine)| machine.kind == crate::machines::MachineKind::ChemMaster5000)
                .map(|(entity, _)| crate::interaction::InteractionMode::UsingMachine(entity))
                .unwrap_or(crate::interaction::InteractionMode::Roaming)
        } else {
            crate::interaction::InteractionMode::Roaming
        };
    }
    if shot == 3 {
        radio.push(
            crate::radio::RadioEntry::new(
                crate::radio::RadioChannel::Common,
                "Chapel rite: 10 seconds remain. Seal it with chemistry now.",
            )
            .urgent()
            .station_wide(),
        );
    }
}
