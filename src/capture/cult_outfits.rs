//! Disposable production-renderer conversion review for all six NPC species.
//! cargo run -- --solo --asset-tour target/cult-outfits --cult-outfit-tour
//! The same actors progress through the real allegiance/vestment systems.
use super::asset_tour::AssetTour;
use crate::{
    allegiance::{AllegianceLedger, Caps},
    arc::{AntagId, CampaignId},
    body::{Bloodstream, Body},
    crew::{appearance::CrewSpecies, CrewAppearance, CrewBody, CrewMember, BODY_OFFSET},
    session::SessionKind,
    AppState,
};
use bevy::prelude::*;

#[derive(Resource, Default)]
pub(super) struct OutfitReview {
    phase: Option<usize>,
    actors: Vec<Entity>,
    originals: Vec<(Entity, CrewAppearance)>,
}

#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct ReviewUpdate;

pub(super) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("01-original-crew", [204.5, 2.4, 209.0], [204.5, 1.0, 200.0]),
    ("02-open-converts", [204.5, 2.4, 209.0], [204.5, 1.0, 200.0]),
    (
        "03-bound-converts",
        [204.5, 2.4, 209.0],
        [204.5, 1.0, 200.0],
    ),
    (
        "04-mutating-converts",
        [204.5, 2.4, 209.0],
        [204.5, 1.0, 200.0],
    ),
    (
        "05-freed-mutating-crew",
        [204.5, 2.4, 209.0],
        [204.5, 1.0, 200.0],
    ),
    ("06-restored-crew", [204.5, 2.4, 209.0], [204.5, 1.0, 200.0]),
    ("07-guard-outfits", [204.5, 2.4, 209.0], [204.5, 1.0, 200.0]),
];

pub(super) fn register(app: &mut App) {
    if !std::env::args().any(|arg| arg == "--cult-outfit-tour") {
        return;
    }
    app.init_resource::<OutfitReview>().add_systems(
        Update,
        stage
            .in_set(ReviewUpdate)
            .after(super::trailer::reset_shot)
            .before(crate::allegiance::sync_vestments)
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<crate::lab::MapReady>)
            .run_if(resource_exists::<AssetTour>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

fn stage(world: &mut World) {
    assert!(!world.contains_resource::<crate::saves::SaveSlot>());
    let shot = {
        let tour = world.resource::<AssetTour>();
        tour.shot.min(tour.saved)
    };
    let actors = world.resource::<OutfitReview>().actors.clone();
    if actors.is_empty() {
        let floor = world
            .resource_mut::<Assets<Mesh>>()
            .add(Cuboid::new(12.0, 0.1, 6.0));
        let floor_mat = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgb(0.35, 0.38, 0.42),
                perceptual_roughness: 0.95,
                ..default()
            });
        world.spawn((
            Mesh3d(floor),
            MeshMaterial3d(floor_mat),
            Transform::from_xyz(204.5, -0.05, 200.0),
            crate::until_we_leave_the_lab(),
        ));
        world.spawn((
            PointLight {
                intensity: 600_000.0,
                range: 20.0,
                radius: 2.0,
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::from_xyz(204.5, 5.0, 204.0),
            crate::until_we_leave_the_lab(),
        ));
        let species = [
            CrewSpecies::HumanMasculine,
            CrewSpecies::HumanFeminine,
            CrewSpecies::Brine,
            CrewSpecies::Veil,
            CrewSpecies::Cairn,
            CrewSpecies::Loop,
        ];
        let actors = species
            .into_iter()
            .enumerate()
            .map(|(index, species)| {
                world
                    .spawn((
                        CrewMember {
                            name: format!("Cult outfit review {species:?}"),
                            role: [
                                "Bridge",
                                "Service",
                                "Medical",
                                "Engineering",
                                "Security",
                                "Cargo",
                            ][index]
                                .into(),
                        },
                        CrewAppearance {
                            species,
                            face_variant: 2,
                            hair_style: 1 + index as u8 % 3,
                            hair_color: index as u8 % 4,
                            skin_tone: index as u8 % 4,
                            mutation_seed: 413,
                        },
                        Body::default(),
                        Bloodstream::default(),
                        Transform::from_xyz(200.5 + index as f32 * 1.6, BODY_OFFSET, 200.0),
                        crate::until_we_leave_the_lab(),
                    ))
                    .id()
            })
            .collect();
        world.resource_mut::<OutfitReview>().actors = actors;
        return;
    }
    let originals = world.resource::<OutfitReview>().originals.clone();
    let current: Vec<_> = actors
        .iter()
        .filter_map(|actor| {
            world
                .query::<(Entity, &CrewBody)>()
                .iter(world)
                .find(|(_, body)| body.crew == *actor)
                .map(|(entity, body)| (entity, body.appearance))
        })
        .collect();
    if current.len() != actors.len() {
        return;
    }
    if originals.is_empty() {
        world.resource_mut::<OutfitReview>().originals = current;
    } else {
        assert_eq!(
            current, originals,
            "conversion must retain each loaded body and identity"
        );
    }
    if world.resource::<OutfitReview>().phase == Some(shot) {
        return;
    }
    for (index, actor) in actors.iter().enumerate() {
        let name = world.get::<CrewMember>(*actor).unwrap().name.clone();
        if shot == 1 || shot == 2 {
            let target = if shot == 1 { 0.65 } else { 0.95 };
            let mut ledger = world.resource_mut::<AllegianceLedger>();
            let current = ledger.get(&name).map_or(0.0, |entry| entry.devotion);
            ledger.nudge(
                &name,
                AntagId::Cult,
                CampaignId(1),
                target - current,
                Caps {
                    members: 10,
                    bound: 10,
                },
            );
        }
        if shot == 3 {
            world.get_mut::<Bloodstream>(*actor).unwrap().0.add_status(
                chem_sim::StatusKind::Mutating,
                300.0,
                1.2,
            );
        }
        if shot == 4 {
            world.resource_mut::<AllegianceLedger>().break_hold(&name);
        }
        if shot == 5 {
            *world.get_mut::<Bloodstream>(*actor).unwrap() = Bloodstream::default();
        }
        if shot == 6 {
            let tier = [
                crate::cult::CultistTier::Watching,
                crate::cult::CultistTier::Silent,
                crate::cult::CultistTier::Blooded,
            ][index % 3];
            world.entity_mut(*actor).insert(crate::cult::Cultist {
                tier,
                wards_incident: None,
            });
        }
    }
    world.resource_mut::<OutfitReview>().phase = Some(shot);
    info!("Cult outfit review phase {shot}: all six body entities and identities retained");
}
