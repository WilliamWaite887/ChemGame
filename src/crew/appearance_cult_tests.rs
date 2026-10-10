use super::*;
use crate::allegiance::{AllegianceLedger, Caps, Rung, Vested};
use crate::arc::{AntagId, CampaignId};
use crate::crew::{dress_crew, tag_crew_surfaces, CrewAssets, CrewModelAsset};

const SPECIES: [CrewSpecies; 6] = [
    CrewSpecies::HumanMasculine,
    CrewSpecies::HumanFeminine,
    CrewSpecies::Brine,
    CrewSpecies::Veil,
    CrewSpecies::Cairn,
    CrewSpecies::Loop,
];

fn presentation_app() -> App {
    let mut app = App::new();
    app.init_resource::<Assets<StandardMaterial>>()
        .insert_resource(CrewAssets {
            models: (0..7)
                .map(|_| CrewModelAsset {
                    scene: default(),
                    animation_graph: default(),
                    animation_nodes: [default();
                        crate::character_animation::CharacterAnimation::COUNT * 2],
                })
                .collect(),
        });
    app
}

fn actor(app: &mut App, species: CrewSpecies) -> Entity {
    app.world_mut()
        .spawn((
            CrewMember {
                name: format!("{species:?}"),
                role: "Medical".into(),
            },
            CrewAppearance {
                species,
                face_variant: 2,
                hair_style: 3,
                hair_color: 1,
                skin_tone: 2,
                mutation_seed: 413,
                ..default()
            },
            crate::body::Bloodstream::default(),
            Transform::from_xyz(3., 0.93, 7.),
        ))
        .id()
}

struct Scene {
    root: Entity,
    forms: Vec<Entity>,
    outfits: Vec<Entity>,
    hair: Entity,
    skin: Entity,
    uniform: Entity,
    animation: Entity,
}

fn imported_scene(app: &mut App, actor: Entity) -> Scene {
    let root = app
        .world()
        .get::<Children>(actor)
        .unwrap()
        .iter()
        .find(|entity| app.world().get::<CrewBody>(*entity).is_some())
        .unwrap();
    let world = app.world_mut();
    let mut marker = |name: String| {
        world
            .spawn((Name::new(name), Visibility::Inherited, ChildOf(root)))
            .id()
    };
    let forms = (0..5).map(|i| marker(format!("NpcForm{i}"))).collect();
    let outfits = (1..4).map(|i| marker(format!("NpcCult{i}"))).collect();
    let hair = marker("NpcHair3".into());
    let material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial::default());
    let mut part = |name: &str| {
        world
            .spawn((
                Name::new(name.to_string()),
                Mesh3d(default()),
                MeshMaterial3d(material.clone()),
                ChildOf(root),
            ))
            .id()
    };
    let skin = part("NpcSkin0__head");
    let uniform = part("NpcUniform__shirt");
    let animation = world
        .spawn((AnimationPlayer::default(), ChildOf(root)))
        .id();
    Scene {
        root,
        forms,
        outfits,
        hair,
        skin,
        uniform,
        animation,
    }
}

fn assert_outfit(app: &App, scene: &Scene, expected: CultOutfit) {
    for (index, entity) in scene.outfits.iter().enumerate() {
        let wanted = if index + 1 == expected as usize {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        assert_eq!(app.world().get::<Visibility>(*entity), Some(&wanted));
    }
}

#[test]
fn conversion_promotion_and_deconversion_keep_every_species_body_and_identity() {
    let mut app = presentation_app();
    app.init_resource::<AllegianceLedger>().add_systems(
        Update,
        (
            crate::allegiance::sync_vestments,
            dress_crew,
            configure_models,
            tag_crew_surfaces,
            refresh_uniforms,
        )
            .chain(),
    );
    let actors: Vec<_> = SPECIES
        .into_iter()
        .map(|species| actor(&mut app, species))
        .collect();
    app.update();
    let scenes: Vec<_> = actors
        .iter()
        .map(|actor| imported_scene(&mut app, *actor))
        .collect();
    app.update();
    let saved: Vec<_> = actors
        .iter()
        .map(|actor| *app.world().get::<CrewAppearance>(*actor).unwrap())
        .collect();
    let skin_colors: Vec<_> = scenes
        .iter()
        .map(|scene| {
            app.world()
                .get::<CrewSurface>(scene.skin)
                .unwrap()
                .base_color
        })
        .collect();
    let material_ids: Vec<_> = scenes
        .iter()
        .map(|scene| {
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(scene.uniform)
                .unwrap()
                .0
                .id()
        })
        .collect();
    let caps = Caps {
        members: 10,
        bound: 10,
    };
    for (devotion, outfit) in [
        (0.3, CultOutfit::Civilian),
        (0.65, CultOutfit::Silent),
        (0.95, CultOutfit::Blooded),
    ] {
        for species in SPECIES {
            let name = format!("{species:?}");
            let mut ledger = app.world_mut().resource_mut::<AllegianceLedger>();
            let current = ledger.get(&name).map_or(0., |entry| entry.devotion);
            ledger.nudge(
                &name,
                AntagId::Cult,
                CampaignId(1),
                devotion - current,
                caps,
            );
        }
        app.update();
        for (index, scene) in scenes.iter().enumerate() {
            assert_outfit(&app, scene, outfit);
            let world = app.world();
            assert_eq!(world.get::<CrewBody>(scene.root).unwrap().theme, index + 1);
            assert_eq!(
                world.get::<CrewBody>(scene.root).unwrap().appearance,
                saved[index]
            );
            assert_eq!(
                world.get::<CrewAppearance>(actors[index]),
                Some(&saved[index])
            );
            assert!(world.get::<AnimationPlayer>(scene.animation).is_some());
            assert_eq!(
                world.get::<Visibility>(scene.hair),
                Some(&Visibility::Inherited)
            );
            assert_eq!(
                world.get::<CrewSurface>(scene.skin).unwrap().base_color,
                skin_colors[index]
            );
            assert_eq!(
                world
                    .get::<MeshMaterial3d<StandardMaterial>>(scene.uniform)
                    .unwrap()
                    .0
                    .id(),
                material_ids[index]
            );
            assert_eq!(
                world.get::<Transform>(actors[index]).unwrap().translation,
                Vec3::new(3., 0.93, 7.)
            );
        }
    }
    for actor in &actors {
        app.world_mut()
            .get_mut::<crate::body::Bloodstream>(*actor)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Mutating, 10., 1.2);
    }
    app.update();
    for scene in &scenes {
        assert_outfit(&app, scene, CultOutfit::Blooded);
        assert_eq!(
            app.world().get::<Visibility>(scene.forms[3]),
            Some(&Visibility::Inherited)
        );
    }
    for species in SPECIES {
        app.world_mut()
            .resource_mut::<AllegianceLedger>()
            .break_hold(&format!("{species:?}"));
    }
    app.update();
    for (index, scene) in scenes.iter().enumerate() {
        assert_outfit(&app, scene, CultOutfit::Civilian);
        assert_eq!(
            app.world()
                .get::<CrewSurface>(scene.uniform)
                .unwrap()
                .base_color,
            Color::srgb(0.45, 0.76, 0.96)
        );
        assert_eq!(
            app.world().get::<CrewAppearance>(actors[index]),
            Some(&saved[index])
        );
        assert_eq!(
            app.world().get::<Visibility>(scene.forms[3]),
            Some(&Visibility::Inherited)
        );
        assert!(app
            .world()
            .get::<AnimationPlayer>(scene.animation)
            .is_some());
    }
}

#[test]
fn replicated_vestments_dress_an_arriving_client_and_restore_its_uniform() {
    // A client has no allegiance ledger. These are the actual wire components,
    // delivered before the imported scene's nodes arrive from asset loading.
    let mut app = presentation_app();
    app.add_systems(
        Update,
        (
            dress_crew,
            configure_models,
            tag_crew_surfaces,
            refresh_uniforms,
        )
            .chain(),
    );
    let actor = actor(&mut app, CrewSpecies::Brine);
    let vested = Vested {
        faction: AntagId::Cult,
        rung: Rung::Open,
    };
    let bytes = postcard::to_allocvec(&vested).unwrap();
    app.world_mut()
        .entity_mut(actor)
        .insert(postcard::from_bytes::<Vested>(&bytes).unwrap());
    app.update();
    let scene = imported_scene(&mut app, actor);
    app.update();
    assert_outfit(&app, &scene, CultOutfit::Silent);
    assert_eq!(
        app.world()
            .get::<CrewSurface>(scene.uniform)
            .unwrap()
            .base_color,
        Color::srgb(0.11, 0.10, 0.14)
    );
    app.world_mut().entity_mut(actor).remove::<Vested>();
    app.update();
    assert_outfit(&app, &scene, CultOutfit::Civilian);
    assert_eq!(
        app.world()
            .get::<CrewSurface>(scene.uniform)
            .unwrap()
            .base_color,
        Color::srgb(0.45, 0.76, 0.96)
    );
    assert!(app.world().get::<CrewBody>(scene.root).is_some());
}

#[test]
fn guards_use_their_tier_and_other_factions_keep_their_own_clothes() {
    for (tier, expected) in [
        (crate::cult::CultistTier::Watching, CultOutfit::Watching),
        (crate::cult::CultistTier::Silent, CultOutfit::Silent),
        (crate::cult::CultistTier::Blooded, CultOutfit::Blooded),
    ] {
        let guard = crate::cult::Cultist {
            tier,
            wards_incident: None,
        };
        assert_eq!(cult_outfit(Some(&guard), None), expected);
    }
    assert_eq!(
        cult_outfit(
            None,
            Some(&Vested {
                faction: AntagId::Spy,
                rung: Rung::Bound
            })
        ),
        CultOutfit::Civilian
    );
}
