//! Disposable public-state tour. Uses the production models and dressing.
use super::*;
use crate::{capture::asset_tour::AssetTour, session::SessionKind, AppState};

#[derive(Resource, Default)]
pub(crate) struct ChangelingReview {
    pub ready: bool,
    shot: Option<usize>,
}
#[derive(Component)]
struct ReviewActor;

pub(crate) fn register(app: &mut App) {
    if crate::capture::asset_tour::output_directory().is_none()
        || !std::env::args().any(|arg| arg == "--changeling-tour")
    {
        return;
    }
    app.init_resource::<ChangelingReview>().add_systems(
        Update,
        seed.before(super::dress)
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<crate::lab::MapReady>)
            .run_if(resource_exists::<AssetTour>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

fn seed(
    mut commands: Commands,
    tour: Res<AssetTour>,
    mut review: ResMut<ChangelingReview>,
    mut actors: Query<(Entity, &mut ChangelingForm, &mut Body), With<ReviewActor>>,
    mut tissue: Query<(Entity, &mut ChangelingTissue)>,
) {
    if !review.ready {
        let actor = crate::crew::spawn_crew_member(
            &mut commands,
            &crate::crew::CrewDef {
                name: "Changeling review".into(),
                role: "Cargo".into(),
                color: [0.6, 0.4, 0.2],
            },
            0.0,
        );
        commands
            .entity(actor)
            .remove::<crate::crew::NeedsDepartmentPlacement>()
            .insert((
                ReviewActor,
                ChangelingForm::default(),
                crate::crew::CrewRoute::standing(),
                Transform::from_xyz(-2.0, 1.0, -0.5),
                crate::until_we_leave_the_lab(),
            ));
        commands.spawn((
            ContainmentCase { campaign: 0 },
            Transform::from_xyz(-1.25, 0.12, -0.5),
            Visibility::Inherited,
            crate::until_we_leave_the_lab(),
        ));
        commands.spawn((
            TissueScrap,
            Transform::from_xyz(-2.65, 0.03, -0.4),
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
    for (_, mut form, mut body) in &mut actors {
        *form = ChangelingForm {
            changing: tour.shot == 1,
            revealed: tour.shot >= 2,
            winding: tour.shot == 3,
        };
        *body = Body::default();
        if (4..=7).contains(&tour.shot) {
            body.0.apply(chem_sim::Damage::of(
                chem_sim::DamageKind::Brute,
                chem_sim::Units::whole(100),
            ));
        }
    }
    if (4..=7).contains(&tour.shot) {
        let state = match tour.shot {
            4 => TissueState::Live,
            5 | 6 => TissueState::Stiff,
            _ => TissueState::Ruptured,
        };
        let wanted = ChangelingTissue {
            campaign: 0,
            state,
            rupture: if tour.shot >= 6 { 1 } else { 0 },
        };
        if let Some((_, mut knot)) = tissue.iter_mut().next() {
            *knot = wanted;
        } else {
            commands.spawn((
                wanted,
                Transform::from_xyz(-2.0, 1.25, -0.5),
                Visibility::Inherited,
                crate::until_we_leave_the_lab(),
            ));
        }
    } else {
        for (entity, _) in &tissue {
            commands.entity(entity).despawn();
        }
    }
}

pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("changeling-cover", [-2.7, 1.6, 1.7], [-2.0, 1.0, -0.5]),
    ("changeling-changing", [-2.7, 1.6, 1.7], [-2.0, 1.0, -0.5]),
    ("changeling-revealed", [-2.7, 1.6, 1.7], [-2.0, 1.0, -0.5]),
    ("changeling-winding", [-2.7, 1.6, 1.7], [-2.0, 1.0, -0.5]),
    (
        "changeling-tissue-live",
        [-2.7, 1.7, 0.7],
        [-2.0, 0.5, -0.5],
    ),
    (
        "changeling-tissue-stiff",
        [-2.7, 1.7, 0.7],
        [-2.0, 0.5, -0.5],
    ),
    (
        "changeling-tissue-split",
        [-2.7, 1.7, 0.7],
        [-2.0, 0.5, -0.5],
    ),
    (
        "changeling-tissue-ruptured",
        [-2.7, 1.7, 0.7],
        [-2.0, 0.5, -0.5],
    ),
    ("changeling-case", [-1.25, 0.65, 0.35], [-1.25, 0.12, -0.5]),
];
