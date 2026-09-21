//! Repeatable real-renderer checks in the existing disposable, no-save tour.
//! cargo run -- --solo --asset-tour target/effect-review --effect-tour
use super::asset_tour::AssetTour;
use crate::{
    body::{Bloodstream, Body},
    character_lab::TestSubject,
    session::SessionKind,
    AppState,
};
use bevy::prelude::*;
use chem_sim::StatusKind;

#[derive(Resource, Default)]
pub(super) struct EffectReview {
    phase: Option<usize>,
}

#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct ReviewUpdate;

pub(super) fn register(app: &mut App) {
    if !std::env::args().any(|arg| arg == "--effect-tour") {
        return;
    }
    app.init_resource::<EffectReview>().add_systems(
        Update,
        stage
            .in_set(ReviewUpdate)
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<EffectReview>)
            .run_if(resource_exists::<AssetTour>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

pub(super) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("neutral-standing", [9.8, 1.5, -2.6], [12.35, 1.0, -3.0]),
    ("neutral-walking", [11.5, 1.6, -7.7], [11.5, 1.0, -4.65]),
    ("cold-standing", [9.8, 1.5, -2.6], [12.35, 1.0, -3.0]),
    ("cold-walking", [11.5, 1.6, -7.7], [11.5, 1.0, -4.65]),
    ("paranoid-standing", [9.8, 1.5, -2.6], [12.35, 1.0, -3.0]),
    ("paranoid-walking", [11.5, 1.6, -7.7], [11.5, 1.0, -4.65]),
    ("mixed-standing", [9.8, 1.5, -2.6], [12.35, 1.0, -3.0]),
    ("mixed-walking", [11.5, 1.6, -7.7], [11.5, 1.0, -4.65]),
    ("cleared-standing", [9.8, 1.5, -2.6], [12.35, 1.0, -3.0]),
    ("cleared-walking", [11.5, 1.6, -7.7], [11.5, 1.0, -4.65]),
];

fn stage(
    tour: Res<AssetTour>,
    mut review: ResMut<EffectReview>,
    mut subjects: Query<(&mut Body, &mut Bloodstream), With<TestSubject>>,
) {
    let phase = tour.shot / 2;
    if subjects.is_empty() || review.phase == Some(phase) {
        return;
    }
    for (mut body, mut blood) in &mut subjects {
        *body = Body::default();
        *blood = Bloodstream::default();
        if phase == 1 || phase == 3 {
            blood.0.add_status(StatusKind::Chilled, 300.0, 1.8);
        }
        if phase == 2 || phase == 3 {
            blood.0.add_status(StatusKind::Paranoid, 300.0, 1.0);
        }
    }
    review.phase = Some(phase);
    info!("Effect review phase {phase}: neutral/cold/paranoid/mixed/cleared");
}
