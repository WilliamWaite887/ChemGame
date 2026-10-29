//! Development-only character and chemistry reaction harness.
//!
//! A real [`Body`] using the ordinary injection/metabolism path is more useful
//! than a pose viewer: if a status looks wrong here, it will look wrong on a
//! crew member for the same reason. The subject and its pre-filled samples are
//! spawned only in debug builds launched with `--character-lab` (or
//! `--effect-tour`, which drives the subject), so an ordinary debug run's
//! Analysis room holds no dummies or test bottles.

use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{ReagentId, Solution, StatusKind, Units};
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::body::{Bloodstream, Body};
#[cfg(test)]
use crate::character_animation::desired_character_animation;
use crate::character_animation::{
    character_animation_speed, load_character_graph, symptom_start_time, AnimationContext,
    CharacterAnimation, CharacterNodes, PresentedSymptom, ReactionSelection,
};
use crate::chem_data::ChemDb;
use crate::containers::{Container, ContainerKind};
use crate::interaction::{InteractRequested, Interactable};
use crate::machines::chemist_entity;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::AppState;

const SUBJECT_MODEL: &str = "3dassets/glb/first_char_test.glb";
const SUBJECT_POSITION: Vec3 = Vec3::new(12.35, 0.94, -3.0);
const LOCOMOTION_START: Vec3 = Vec3::new(9.75, 0.94, -4.65);
const LOCOMOTION_END: Vec3 = Vec3::new(13.15, 0.94, -4.65);
const RACK_POSITION: Vec3 = Vec3::new(10.15, 0.40, -1.15);
const SAMPLE_Y: f32 = 0.86;
const SAMPLE_UNITS: i32 = 5;

/// Broad enough to exercise every current presentation channel without
/// turning the development rack into a duplicate of the chemistry book.
const TEST_DOSES: [(&str, &str); 9] = [
    ("hyperzine", "hastened"),
    ("chloral_hydrate", "sedated + blurred"),
    ("hooch", "drunk + unsteady"),
    ("phlogiston", "burning"),
    ("cryostylane", "chilled"),
    ("unstable_mutagen", "mutating + irradiated"),
    ("space_drugs", "euphoric + hallucinating"),
    ("bath_salts", "paranoid + hastened"),
    ("carbon_dioxide", "choking"),
];

pub struct CharacterLabPlugin;

impl Plugin for CharacterLabPlugin {
    fn build(&self, app: &mut App) {
        if !enabled(cfg!(debug_assertions), std::env::args()) {
            return;
        }

        app.add_systems(
            OnEnter(AppState::Playing),
            (
                load_character_lab_assets,
                spawn_character_lab.run_if(is_authority),
            ),
        )
        .add_systems(
            Update,
            (
                dress_test_subjects,
                configure_test_subject_faces.after(dress_test_subjects),
                tag_test_subject_surfaces.after(dress_test_subjects),
                attach_test_subject_animation.after(dress_test_subjects),
                drive_test_subject_animation.after(attach_test_subject_animation),
                pace_locomotion_previews.run_if(is_authority),
                reset_subject_and_samples.run_if(is_authority),
                preview_effect_controls.run_if(is_authority),
            )
                .run_if(in_state(AppState::Playing)),
        );
    }
}

/// Whether this run spawns the lab: debug builds asked for it by flag only.
fn enabled(debug: bool, mut args: impl Iterator<Item = String>) -> bool {
    debug && args.any(|arg| arg == "--character-lab" || arg == "--effect-tour")
}

/// Replicated identity for a development body. The mesh remains local
/// presentation, like chemist and crew meshes.
#[derive(Component, Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct TestSubject;

/// Replicated marker for the second debug mannequin that continuously walks
/// the short Analysis-room test lane.
#[derive(Component, Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct LocomotionPreview;

/// Authority-only integration state. Position itself already replicates.
#[derive(Component)]
struct LocomotionPreviewState {
    progress: f32,
    direction: f32,
}

/// The movable visual child. Effects animate this, never the authoritative
/// root used by reach checks and replication.
#[derive(Component)]
pub(crate) struct TestSubjectVisual {
    pub(crate) subject: Entity,
    pub(crate) rest: Vec3,
    face_variant: u8,
}

#[derive(Component)]
struct TestSubjectFaceConfigured;

/// A material-bearing mesh nested inside the imported GLB scene.
#[derive(Component)]
pub(crate) struct TestSubjectSurface {
    pub(crate) subject: Entity,
    pub(crate) base_color: Color,
    pub(crate) base_alpha_mode: AlphaMode,
}

#[derive(Component)]
struct TestDose(ReagentId);

#[derive(Resource)]
struct CharacterLabAssets {
    subject: Handle<WorldAsset>,
    animation_graph: Handle<AnimationGraph>,
    animation_nodes: CharacterNodes,
}

#[derive(Component)]
struct TestSubjectAnimationPlayer {
    subject: Entity,
    current: CharacterAnimation,
    reaction: ReactionSelection,
}

fn load_character_lab_assets(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut animation_graphs: ResMut<Assets<AnimationGraph>>,
) {
    let (animation_graph, animation_nodes) = load_character_graph(
        &mut commands,
        &asset_server,
        &mut animation_graphs,
        SUBJECT_MODEL,
    );
    commands.insert_resource(CharacterLabAssets {
        subject: asset_server.load(GltfAssetLabel::Scene(0).from_asset(SUBJECT_MODEL)),
        animation_graph,
        animation_nodes,
    });

    // A deliberately plain local-only plinth for the sample row. The bottles
    // themselves are replicated ordinary containers; this is just enough
    // visual structure to keep them off the floor and easy to aim at.
    commands.spawn((
        Name::new("character effect sample rack"),
        Mesh3d(meshes.add(Cuboid::new(3.65, 0.80, 0.55))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.25, 0.29, 0.34),
            perceptual_roughness: 0.72,
            metallic: 0.18,
            ..default()
        })),
        Transform::from_translation(RACK_POSITION),
        crate::until_we_leave_the_lab(),
    ));
}

fn spawn_character_lab(mut commands: Commands, db: Res<ChemDb>) {
    commands.spawn((
        Name::new("chemical test subject"),
        TestSubject,
        Body::default(),
        Bloodstream::default(),
        Interactable::new("reset chemical test subject and samples"),
        Transform::from_translation(SUBJECT_POSITION)
            .with_rotation(Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2)),
        Visibility::default(),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));

    commands.spawn((
        Name::new("chemical locomotion test subject"),
        TestSubject,
        LocomotionPreview,
        LocomotionPreviewState {
            progress: 0.0,
            direction: 1.0,
        },
        Body::default(),
        Bloodstream::default(),
        Interactable::new("reset moving chemical test subject and samples"),
        Transform::from_translation(LOCOMOTION_START).with_rotation(locomotion_facing(1.0)),
        Visibility::default(),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));

    commands.spawn((
        Name::new("character effect test syringe"),
        Container::new(ContainerKind::Syringe),
        Interactable::new("effect-test syringe"),
        Transform::from_xyz(11.90, SAMPLE_Y, -0.95),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));

    let start_x = RACK_POSITION.x - 1.55;
    for (index, (key, effect)) in TEST_DOSES.into_iter().enumerate() {
        let reagent = db.reagent(key);
        let reagent_name = db.reagents.get(reagent).name.clone();
        let mut sample = Container::new(ContainerKind::Bottle);
        refill_sample(&mut sample, reagent, db.reagents.get(reagent).ph);
        commands.spawn((
            Name::new(format!("{reagent_name} effect sample")),
            sample,
            TestDose(reagent),
            Interactable::new(format!("{reagent_name} sample — {effect}")),
            Transform::from_xyz(
                start_x + index as f32 * (3.10 / (TEST_DOSES.len() - 1) as f32),
                SAMPLE_Y,
                RACK_POSITION.z,
            ),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

fn refill_sample(container: &mut Container, reagent: ReagentId, ph: f32) {
    container.solution = Solution::new(container.kind.capacity());
    let _ = container
        .solution
        .add_profiled(reagent, Units::whole(SAMPLE_UNITS), 1.0, ph);
}

fn dress_test_subjects(
    mut commands: Commands,
    assets: Option<Res<CharacterLabAssets>>,
    subjects: Query<Entity, Added<TestSubject>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for subject in &subjects {
        commands
            .entity(subject)
            .insert_if_new(Visibility::default());
        commands.spawn((
            Name::new("first character model visual"),
            WorldAssetRoot(assets.subject.clone()),
            Transform::default(),
            Visibility::default(),
            TestSubjectVisual {
                subject,
                rest: Vec3::ZERO,
                face_variant: (subject.index().index() % 3) as u8,
            },
            ChildOf(subject),
        ));
    }
}

fn test_subject_face_variant(name: &str) -> Option<u8> {
    let prefix = name.strip_prefix("Face")?;
    prefix.get(..2)?.parse::<u8>().ok()?.checked_sub(1)
}

fn configure_test_subject_faces(
    mut commands: Commands,
    mut nodes: Query<(Entity, &Name, &mut Visibility), Without<TestSubjectFaceConfigured>>,
    parents: Query<&ChildOf>,
    visuals: Query<&TestSubjectVisual>,
) {
    for (entity, name, mut visibility) in &mut nodes {
        let Some(variant) = test_subject_face_variant(name.as_str()) else {
            continue;
        };
        let Some(subject) = test_subject_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let selected = visuals
            .iter()
            .find(|visual| visual.subject == subject)
            .is_some_and(|visual| visual.face_variant == variant);
        *visibility = if selected {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        commands.entity(entity).insert(TestSubjectFaceConfigured);
    }
}

/// Imported scenes own their material handles several hierarchy levels below
/// `WorldAssetRoot`. Give each surface a private material before status tinting
/// it, so a future second mannequin cannot recolour the first one.
fn tag_test_subject_surfaces(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    meshes: Query<
        (Entity, &MeshMaterial3d<StandardMaterial>),
        (With<Mesh3d>, Without<TestSubjectSurface>),
    >,
    parents: Query<&ChildOf>,
    visuals: Query<&TestSubjectVisual>,
) {
    for (entity, material) in &meshes {
        let Some(subject) = test_subject_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let Some(source) = materials.get(&material.0).cloned() else {
            continue;
        };
        let base_color = source.base_color;
        let base_alpha_mode = source.alpha_mode;
        commands.entity(entity).insert((
            MeshMaterial3d(materials.add(source)),
            TestSubjectSurface {
                subject,
                base_color,
                base_alpha_mode,
            },
        ));
    }
}

fn test_subject_ancestor(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    visuals: &Query<&TestSubjectVisual>,
) -> Option<Entity> {
    for _ in 0..64 {
        if let Ok(visual) = visuals.get(entity) {
            return Some(visual.subject);
        }
        entity = parents.get(entity).ok()?.parent();
    }
    None
}

fn attach_test_subject_animation(
    mut commands: Commands,
    assets: Option<Res<CharacterLabAssets>>,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    visuals: Query<&TestSubjectVisual>,
    locomotion_previews: Query<(), With<LocomotionPreview>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, mut player) in &mut players {
        let Some(subject) = test_subject_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let initial = if locomotion_previews.contains(subject) {
            CharacterAnimation::Walk
        } else {
            CharacterAnimation::Idle
        };
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(
                &mut player,
                assets.animation_nodes[initial as usize],
                Duration::ZERO,
            )
            .repeat();
        commands.entity(entity).insert((
            AnimationGraphHandle(assets.animation_graph.clone()),
            transitions,
            TestSubjectAnimationPlayer {
                subject,
                current: initial,
                reaction: ReactionSelection::default(),
            },
        ));
    }
}

fn drive_test_subject_animation(
    mut commands: Commands,
    time: Res<Time>,
    assets: Option<Res<CharacterLabAssets>>,
    bloods: Query<(&Bloodstream, Option<&crate::body::Body>)>,
    locomotion_previews: Query<(), With<LocomotionPreview>>,
    mut players: Query<(
        Entity,
        &mut AnimationPlayer,
        &mut AnimationTransitions,
        &mut TestSubjectAnimationPlayer,
    )>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (rig, mut player, mut transitions, mut controller) in &mut players {
        let Ok((blood, body)) = bloods.get(controller.subject) else {
            continue;
        };
        let moving = locomotion_previews.contains(controller.subject);
        let desired = controller.reaction.resolve(
            &blood.0,
            AnimationContext {
                moving,
                collapsed: body.is_some_and(|b| b.0.collapsed),
                ..default()
            },
            time.delta_secs(),
        );
        let node = controller.reaction.node(desired, &assets.animation_nodes);
        let speed = character_animation_speed(&blood.0, desired);
        if desired != controller.current || transitions.get_main_animation() != Some(node) {
            // Keep the current beat when only expression strength changes.
            let seek = if desired == controller.current {
                transitions
                    .get_main_animation()
                    .and_then(|old| player.animation(old))
                    .map(|active| active.seek_time())
            } else {
                None
            }
            .unwrap_or_else(|| symptom_start_time(controller.subject, desired));
            transitions
                .play(&mut player, node, Duration::from_millis(320))
                .repeat()
                .set_speed(speed)
                .set_seek_time(seek);
            commands
                .entity(controller.subject)
                .insert(PresentedSymptom(desired.authored_symptom()));
            crate::character_animation::update_ragdoll(
                &mut commands,
                rig,
                controller.current,
                desired,
                Vec3::ZERO,
                Some((controller.subject, SUBJECT_POSITION.y)),
            );
            controller.current = desired;
        } else if let Some(active) = player.animation_mut(node) {
            active.set_speed(speed);
        }
    }
}

fn pace_locomotion_previews(
    time: Res<Time>,
    mut previews: Query<
        (
            &Body,
            &Bloodstream,
            &mut Transform,
            &mut LocomotionPreviewState,
        ),
        With<LocomotionPreview>,
    >,
) {
    let lane_length = LOCOMOTION_START.distance(LOCOMOTION_END);
    for (body, blood, mut transform, mut state) in &mut previews {
        if body.0.collapsed || blood.0.incapacitated() || blood.0.appears_dead() {
            continue;
        }

        let drunk = blood.0.status(StatusKind::Drunk).intensity
            + blood.0.status(StatusKind::Unsteady).intensity;
        let sedated = blood.0.status(StatusKind::Sedated).intensity
            + blood.0.status(StatusKind::Sluggish).intensity;
        let hastened = blood.0.status(StatusKind::Hastened).intensity;
        let speed =
            (0.82 + hastened.min(2.0) * 0.07 - drunk.min(3.0) * 0.07 - sedated.min(3.0) * 0.10)
                .clamp(0.34, 1.10);
        state.progress += state.direction * speed * time.delta_secs().min(0.1) / lane_length;
        if state.progress >= 1.0 {
            state.progress = 1.0;
            state.direction = -1.0;
        } else if state.progress <= 0.0 {
            state.progress = 0.0;
            state.direction = 1.0;
        }

        let mut position = LOCOMOTION_START.lerp(LOCOMOTION_END, state.progress);
        position.z += (state.progress * std::f32::consts::TAU * 2.0).sin() * drunk.min(3.0) * 0.018;
        transform.translation = position;
        transform.rotation = locomotion_facing(state.direction);
    }
}

// Blender's -Y front becomes +Z in the exported glTF. Rotate that axis
// toward the lane velocity instead of assuming Bevy's conventional -Z.
fn locomotion_facing(direction: f32) -> Quat {
    Quat::from_rotation_y(if direction > 0.0 {
        std::f32::consts::FRAC_PI_2
    } else {
        -std::f32::consts::FRAC_PI_2
    })
}

#[derive(Component)]
struct EffectPreviewLabel;

/// Debug-only, authority-owned status injection. Ordinary samples still exercise
/// metabolism; these controls isolate symptoms for visual comparisons.
fn preview_effect_controls(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    text_focus: Option<Res<crate::local_input::TextInputActive>>,
    mut mode: Local<usize>,
    mut strong: Local<bool>,
    mut subjects: Query<(&mut Body, &mut Bloodstream), With<TestSubject>>,
    mut labels: Query<&mut Text, With<EffectPreviewLabel>>,
) {
    if text_focus.is_some_and(|focus| focus.0)
        || !(keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight))
        || subjects.is_empty()
    {
        return;
    }
    if keys.just_pressed(KeyCode::F11) {
        *mode = (*mode + 1) % EFFECT_PREVIEWS.len();
    } else if keys.just_pressed(KeyCode::F12) {
        *strong = !*strong;
    } else {
        return;
    }
    let intensity = if *strong { 1.8 } else { 0.6 };
    for (mut body, mut blood) in &mut subjects {
        *body = Body::default();
        blood.0 = isolated_preview_blood(*mode, intensity);
    }
    let name = EFFECT_PREVIEWS[*mode].0;
    let label = format!(
        "EFFECT PREVIEW: {name} ({intensity:.1})\nCtrl+F11: next | Ctrl+F12: intensity\nE on subject: clear; samples still work"
    );
    if let Ok(mut text) = labels.single_mut() {
        text.0 = label;
    } else {
        commands.spawn((
            EffectPreviewLabel,
            Text::new(label),
            TextFont {
                font_size: FontSize::Px(16.0),
                ..default()
            },
            Node {
                position_type: PositionType::Absolute,
                right: px(18),
                top: px(100),
                ..default()
            },
            crate::until_we_leave_the_lab(),
        ));
    }
}

const EFFECT_PREVIEWS: &[(&str, &[StatusKind])] = &[
    ("Neutral", &[]),
    ("Chilled", &[StatusKind::Chilled]),
    ("Paranoid", &[StatusKind::Paranoid]),
    (
        "Chilled + Paranoid",
        &[StatusKind::Chilled, StatusKind::Paranoid],
    ),
    ("Burning", &[StatusKind::Burning]),
    ("Hallucinating", &[StatusKind::Hallucinating]),
    ("Euphoric", &[StatusKind::Euphoric]),
    ("Choking", &[StatusKind::Choking]),
    ("Hastened", &[StatusKind::Hastened]),
    ("Sedated", &[StatusKind::Sedated]),
    ("Drunk", &[StatusKind::Drunk]),
    (
        "Euphoric + Hallucinating",
        &[StatusKind::Euphoric, StatusKind::Hallucinating],
    ),
    (
        "Burning + Choking",
        &[StatusKind::Burning, StatusKind::Choking],
    ),
];

fn isolated_preview_blood(mode: usize, intensity: f32) -> chem_sim::Bloodstream {
    let mut blood = chem_sim::Bloodstream::default();
    for &status in EFFECT_PREVIEWS[mode].1 {
        blood.add_status(status, 300.0, intensity);
    }
    blood
}

fn reset_subject_and_samples(
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    transforms: Query<&Transform>,
    mut subjects: Query<(&mut Body, &mut Bloodstream), With<TestSubject>>,
    mut samples: Query<(&TestDose, &mut Container)>,
) {
    for request in requests.read() {
        let Ok((mut body, mut blood)) = subjects.get_mut(request.target) else {
            continue;
        };
        let Some(chemist) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let (Ok(actor), Ok(target)) = (transforms.get(chemist), transforms.get(request.target))
        else {
            continue;
        };
        if !crate::interaction::authority_target_in_reach(
            actor.translation,
            target.translation,
            crate::interaction::REACH,
        ) {
            continue;
        }

        body.0 = chem_sim::Vitals::default();
        blood.0 = chem_sim::Bloodstream::default();
        for (dose, mut container) in &mut samples {
            refill_sample(&mut container, dose.0, db.reagents.get(dose.0).ph);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> chem_sim::ChemData {
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("character-lab chemistry should load")
    }

    #[test]
    fn every_effect_sample_names_a_real_reagent() {
        let db = data();
        for (key, _) in TEST_DOSES {
            assert!(db.reagents.id_of(key).is_some(), "unknown test dose {key}");
        }
    }

    #[test]
    fn isolated_previews_start_clean_and_keep_intensities_separate() {
        for (mode, (_, statuses)) in EFFECT_PREVIEWS.iter().enumerate() {
            let count = statuses.len();
            let blood = isolated_preview_blood(mode, 0.6);
            assert_eq!(blood.active_statuses().count(), count);
            for status in chem_sim::StatusKind::ALL {
                assert_eq!(
                    blood.status(status).intensity,
                    if statuses.contains(&status) { 0.6 } else { 0.0 }
                );
            }
            assert!(!blood.incapacitated());
        }
        assert_eq!(
            isolated_preview_blood(1, 1.8)
                .status(StatusKind::Chilled)
                .intensity,
            1.8
        );
    }

    #[test]
    fn exported_character_is_bevy_compatible_gltf() {
        let bytes = include_bytes!("../../assets/3dassets/glb/first_char_test.glb");
        let gltf =
            bevy::gltf::gltf::Gltf::from_slice(bytes).expect("test character must parse as glTF");
        let animation_names: Vec<_> = gltf
            .animations()
            .filter_map(|animation| animation.name())
            .collect();
        assert_eq!(
            animation_names,
            [
                "Collapsed",
                "Idle",
                "Sedated",
                "Sitting",
                "Stimulated",
                "Unsteady",
                "Walk",
                "WalkDrunk",
                "Working",
            ]
        );
        assert_eq!(gltf.skins().count(), 1, "the runtime mesh must stay rigged");
        assert_eq!(
            gltf.materials().count(),
            7,
            "the authored character palette must survive export"
        );
        let node_names: Vec<_> = gltf.nodes().filter_map(|node| node.name()).collect();
        for removed in [
            "VisorGeometry",
            "VisorStrap.L",
            "VisorStrap.R",
            "VisorStrap.Back",
        ] {
            assert!(
                !node_names.contains(&removed),
                "removed face obstruction {removed} must not return"
            );
        }
        for detail in [
            "ChemistryBadge",
            "Face01.Eye.L",
            "Face01.Eye.R",
            "Face01.Nose",
            "Face01.Mouth",
            "Face01.Hair.Cap",
            "Face02.Eye.L",
            "Face02.Eye.R",
            "Face02.Nose",
            "Face02.Mouth.L",
            "Face02.Mouth.R",
            "Face02.Hair.Cap",
            "Face03.Eye.L",
            "Face03.Eye.R",
            "Face03.Nose",
            "Face03.Mouth",
            "Face03.Hair.Crop",
            "Ear.L",
            "Ear.R",
            "Thumb.L",
            "Thumb.R",
            "LabCoatShell",
            "TrouserShell",
            "UndersleeveShell",
            "BootShell",
            "CoatPocket.L",
            "CoatPocket.R",
            "CoatPocketFlap.L",
            "CoatPocketFlap.R",
            "JacketCollarSeam.L",
            "JacketCollarSeam.R",
            "JacketPlacket.Top",
            "JacketPlacket.Bottom",
            "TrouserWaistband",
            "wrist.L",
            "wrist.R",
            "clavicle.L",
            "clavicle.R",
            "ankle.L",
            "ankle.R",
        ] {
            assert!(
                node_names.contains(&detail),
                "the authored rig node {detail} must survive export"
            );
        }
        for control in [
            "ik_hand.L",
            "ik_hand.R",
            "ik_foot.L",
            "ik_foot.R",
            "orient_foot.L",
            "orient_foot.R",
            "pole_elbow.L",
            "pole_elbow.R",
            "pole_knee.L",
            "pole_knee.R",
        ] {
            assert!(
                !node_names.contains(&control),
                "Blender-only control {control} must not enter the runtime skeleton"
            );
        }
    }

    #[test]
    fn every_department_export_keeps_the_shared_rig_and_three_faces() {
        let variants = [
            ("player", "ChemistryBadge"),
            ("medical", "MedicalBadge.Vertical"),
            ("security", "SecurityShoulder.L"),
            ("engineering", "EngineeringBeltBuckle"),
            ("cargo", "CargoHarnessBuckle"),
            ("service", "ServiceApron"),
            ("corwin", "Corwin.Signet"),
            ("cult_watching", "CultWatching.FaceCloth"),
            ("cult_silent", "CultSilent.MaskJaw"),
            ("cult_blooded", "CultBlooded.MaskJaw"),
        ];
        for (department, role_marker) in variants {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets")
                .join("3dassets")
                .join("glb")
                .join(format!("first_char_{department}.glb"));
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
            let gltf = bevy::gltf::gltf::Gltf::from_slice(&bytes)
                .unwrap_or_else(|error| panic!("{} is not valid glTF: {error}", path.display()));
            assert_eq!(gltf.skins().count(), 1, "{department} lost the shared rig");
            assert_eq!(
                gltf.animations().count(),
                9,
                "{department} lost authored actions"
            );
            let nodes: Vec<_> = gltf.nodes().filter_map(|node| node.name()).collect();
            assert!(
                nodes.contains(&role_marker),
                "{department} export is missing {role_marker}"
            );
            for face in [
                "Face01.Eye.L",
                "Face01.Hair.Cap",
                "Face02.Eye.L",
                "Face02.Hair.Cap",
                "Face03.Eye.L",
                "Face03.Hair.Crop",
            ] {
                assert!(nodes.contains(&face), "{department} is missing {face}");
            }
            for ear in ["Ear.L", "Ear.R"] {
                assert!(nodes.contains(&ear), "{department} is missing {ear}");
            }
            assert!(
                !nodes.contains(&"VisorGeometry"),
                "{department} brought the removed visor back"
            );
            for obsolete_block_mask in ["CultSilent.AngularMask", "CultBlooded.ReinforcedMask"] {
                assert!(
                    !nodes.contains(&obsolete_block_mask),
                    "{department} brought obsolete block mask {obsolete_block_mask} back"
                );
            }
        }
    }

    #[test]
    fn drug_statuses_select_the_matching_authored_animation() {
        let mut blood = chem_sim::Bloodstream::default();
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Idle
        );
        blood.add_status(StatusKind::Hastened, 5.0, 1.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Stimulated
        );
        blood.add_status(StatusKind::Unsteady, 5.0, 1.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Unsteady
        );
        blood.add_status(StatusKind::Sedated, 5.0, 1.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Sedated,
            "sedation wins when several drugs are active"
        );
        blood.add_status(StatusKind::Sedated, 5.0, 4.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Collapsed,
            "incapacitation switches to the authored collapsed posture"
        );
    }

    #[test]
    fn moving_preview_uses_walk_and_drunk_walk() {
        let mut blood = chem_sim::Bloodstream::default();
        assert_eq!(
            desired_character_animation(&blood, true),
            CharacterAnimation::Walk
        );
        blood.add_status(StatusKind::Drunk, 5.0, 1.0);
        assert_eq!(
            desired_character_animation(&blood, true),
            CharacterAnimation::WalkDrunk
        );
        blood.add_status(StatusKind::Sedated, 5.0, 4.0);
        assert_eq!(
            desired_character_animation(&blood, true),
            CharacterAnimation::Collapsed,
            "incapacitation still overrides locomotion"
        );
    }

    #[test]
    fn moving_preview_faces_its_direction_of_travel() {
        for (direction, travel) in [(1.0, Vec3::X), (-1.0, Vec3::NEG_X)] {
            let model_forward = locomotion_facing(direction) * Vec3::Z;
            assert!(
                model_forward.dot(travel) > 0.999,
                "exported +Z model forward must follow lane velocity"
            );
        }
    }

    #[test]
    fn the_lab_spawns_only_when_a_debug_run_asks_for_it() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(!enabled(true, args(&["chemgame", "--solo"]).into_iter()));
        assert!(enabled(
            true,
            args(&["chemgame", "--character-lab"]).into_iter()
        ));
        assert!(enabled(
            true,
            args(&["chemgame", "--effect-tour"]).into_iter()
        ));
        assert!(!enabled(
            false,
            args(&["chemgame", "--character-lab"]).into_iter()
        ));
    }

    #[test]
    fn a_sample_is_small_enough_for_one_non_overdose_test() {
        let db = data();
        for (key, _) in TEST_DOSES {
            let reagent = db.reagents.get(db.reagent(key));
            if let Some(overdose) = reagent.overdose {
                assert!(
                    Units::whole(SAMPLE_UNITS) < overdose,
                    "{key} sample starts at its overdose threshold"
                );
            }
        }
    }
}
