//! Your own arms, seen from behind your own eyes.
//!
//! `hide_own_body` hides your whole character from your camera, so until now
//! a held beaker floated at `containers::HOLD_OFFSET` with nothing holding it.
//! This is a second copy of the player's own character, local to this peer
//! and never replicated, hung from the camera so its eyes are the camera's.
//! Its arms hang out of view until a hand is full or it acts; then the
//! first-person takes in `chem_actions.glb` (`FpHoldR`, `FpPunch`, ...) raise
//! them into frame, and `stagecraft::animate_items` puts the held item in the
//! hand.
//!
//! Drawn by the one world camera, so room lighting and ambient occlusion fall
//! on it exactly as on the station. Like a held item before it, it can clip
//! into a wall you stand against.
//!
//! Arms and held items hang in a [`ViewmodelSpace`] stretched across the view
//! as the FOV widens, so they fill the corner of the screen as they do at
//! 45° instead of shrinking toward the crosshair.

use std::time::Duration;

use bevy::light::NotShadowCaster;
use bevy::prelude::*;

use super::{ChemistAssets, LocalPlayer, PlayerCamera};
use crate::body::{Bloodstream, Body};
use crate::character_animation::CharacterAnimation;
use crate::containers::Hand;

/// Where the character's eyes are in its own model space (glTF, +Z forward),
/// measured from the rig's eye objects. The viewmodel hangs so this point is
/// the camera.
const EYES: Vec3 = Vec3::new(0.0, 0.655, 0.09);

/// The vertical FOV the first-person poses were framed for. Wider than the
/// 45° default on purpose: a hand is never more than an arm's length away, and
/// at 45° a beaker that close fills a quarter of the screen.
const FRAMED_FOV: f32 = 70.0 * std::f32::consts::PI / 180.0;

/// Between the local camera and everything first-person: the viewmodel and
/// your held items. Scaled across the view (x and y, never depth) by how much
/// wider the FOV is than [`FRAMED_FOV`], which cancels the projection exactly:
/// every point lands on the same pixel it would at 45°.
#[derive(Component)]
pub(crate) struct ViewmodelSpace;

/// The viewmodel's root. A child of [`ViewmodelSpace`].
#[derive(Component)]
pub(crate) struct Viewmodel;

/// One of the viewmodel's two hand joints, where your held item goes.
#[derive(Component)]
pub(crate) struct ViewmodelHand(pub Hand);

/// The viewmodel's head joint, shrunk away every frame: the camera sits in it.
#[derive(Component)]
struct ViewmodelHead;

#[derive(Component)]
struct ViewmodelAnimation {
    current: CharacterAnimation,
}

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (
            spawn_viewmodel,
            tag_viewmodel_parts,
            attach_viewmodel_animation,
            drive_viewmodel.after(crate::stagecraft::PresentActions),
            show_viewmodel,
        )
            .chain()
            .run_if(in_state(crate::AppState::Playing)),
    )
    .add_systems(
        PostUpdate,
        (shrink_viewmodel_head, fit_viewmodel_to_fov)
            .after(bevy::app::AnimationSystems)
            .before(bevy::transform::TransformSystems::Propagate),
    );
}

fn spawn_viewmodel(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    cameras: Query<Entity, Added<PlayerCamera>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for camera in &cameras {
        let space = commands
            .spawn((
                Name::new("first-person space"),
                ViewmodelSpace,
                Transform::default(),
                Visibility::Inherited,
                ChildOf(camera),
            ))
            .id();
        // Turned to face the camera's -Z, as `dress_chemists` turns a body.
        let turn = Quat::from_rotation_y(std::f32::consts::PI);
        commands.spawn((
            Name::new("first-person arms"),
            Viewmodel,
            WorldAssetRoot(assets.model.clone()),
            Transform::from_translation(-(turn * EYES)).with_rotation(turn),
            Visibility::Inherited,
            ChildOf(space),
        ));
    }
}

/// How far to stretch first-person space across the view at this vertical FOV.
fn fov_stretch(fov: f32) -> Vec3 {
    let k = (fov * 0.5).tan() / (FRAMED_FOV * 0.5).tan();
    Vec3::new(k, k, 1.0)
}

/// After `fx` has set this frame's FOV (the slider, and the stimulant and
/// sedative widening and narrowing on top), so the arms hold still through it.
fn fit_viewmodel_to_fov(
    cameras: Query<&Projection, With<PlayerCamera>>,
    mut spaces: Query<(&ChildOf, &mut Transform), With<ViewmodelSpace>>,
) {
    for (camera, mut space) in &mut spaces {
        let Ok(Projection::Perspective(projection)) = cameras.get(camera.parent()) else {
            continue;
        };
        let stretch = fov_stretch(projection.fov);
        if space.scale != stretch {
            space.scale = stretch;
        }
    }
}

fn under_viewmodel(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    roots: &Query<(), With<Viewmodel>>,
) -> bool {
    for _ in 0..64 {
        if roots.contains(entity) {
            return true;
        }
        let Ok(parent) = parents.get(entity) else {
            return false;
        };
        entity = parent.parent();
    }
    false
}

/// Finds the hands and head as the scene spawns, and keeps its meshes from
/// casting a pair of disembodied arms' shadows onto the floor.
fn tag_viewmodel_parts(
    mut commands: Commands,
    joints: Query<(Entity, &Name), Added<Name>>,
    meshes: Query<Entity, Added<Mesh3d>>,
    parents: Query<&ChildOf>,
    roots: Query<(), With<Viewmodel>>,
) {
    for (entity, name) in &joints {
        let part = match name.as_str() {
            "hand.R" => Some(ViewmodelHand(Hand::Right)),
            "hand.L" => Some(ViewmodelHand(Hand::Left)),
            "head" => None,
            _ => continue,
        };
        if !under_viewmodel(entity, &parents, &roots) {
            continue;
        }
        match part {
            Some(hand) => commands.entity(entity).insert(hand),
            None => commands.entity(entity).insert(ViewmodelHead),
        };
    }
    for mesh in &meshes {
        if under_viewmodel(mesh, &parents, &roots) {
            commands.entity(mesh).insert(NotShadowCaster);
        }
    }
}

fn attach_viewmodel_animation(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    roots: Query<(), With<Viewmodel>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, mut player) in &mut players {
        if !under_viewmodel(entity, &parents, &roots) {
            continue;
        }
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(
                &mut player,
                assets.animation_nodes[CharacterAnimation::Idle as usize],
                Duration::ZERO,
            )
            .repeat();
        commands.entity(entity).insert((
            AnimationGraphHandle(assets.animation_graph.clone()),
            transitions,
            ViewmodelAnimation {
                current: CharacterAnimation::Idle,
            },
        ));
    }
}

/// Arms at rest — out of frame — unless a hand is full or you are acting.
#[allow(clippy::type_complexity)]
fn drive_viewmodel(
    time: Res<Time>,
    assets: Option<Res<ChemistAssets>>,
    me: Query<
        (
            Entity,
            &Bloodstream,
            Option<&Body>,
            Option<&crate::stagecraft::Performance>,
            Option<&crate::machines::AgitationRun>,
        ),
        With<LocalPlayer>,
    >,
    held: Query<(
        &crate::containers::HeldBy,
        Option<&crate::containers::InventorySlot>,
    )>,
    mut players: Query<(
        &mut AnimationPlayer,
        &mut AnimationTransitions,
        &mut ViewmodelAnimation,
    )>,
) {
    let (Some(assets), Ok((me, blood, body, performance, agitating))) = (assets, me.single())
    else {
        return;
    };
    let down = body.is_some_and(|body| body.0.collapsed)
        || blood.0.incapacitated()
        || blood.0.knocked_down()
        || blood.0.appears_dead();
    let wanted = if down {
        CharacterAnimation::Collapsed
    } else {
        performance
            .and_then(|performance| performance.first_person(&blood.0))
            .unwrap_or(CharacterAnimation::Idle)
    };
    for (mut player, mut transitions, mut viewmodel) in &mut players {
        if wanted != viewmodel.current {
            transitions
                .play(
                    &mut player,
                    assets.animation_nodes[wanted as usize],
                    Duration::from_millis(120),
                )
                .repeat();
            viewmodel.current = wanted;
        }
        crate::character_animation::drive_holds(
            &mut player,
            &assets.animation_nodes,
            true,
            crate::character_animation::hands_full(me, held.iter()),
            crate::character_animation::swirling_arm(me, agitating, &held),
            viewmodel.current,
            time.delta_secs(),
        );
    }
}

/// Out of the way while capture mode's free camera flies: then your real body
/// is on show instead (`hide_own_body`).
fn show_viewmodel(
    capture: Option<Res<crate::capture::CaptureState>>,
    mut roots: Query<&mut Visibility, With<Viewmodel>>,
) {
    let wanted = if capture.is_some_and(|capture| capture.free_camera) {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    for mut visibility in &mut roots {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// After the animation writes this frame's pose and before it is propagated:
/// the face, hair and skull are all bound to this one joint, so shrinking it
/// takes the whole head out of the camera's way.
fn shrink_viewmodel_head(mut heads: Query<&mut Transform, With<ViewmodelHead>>) {
    for mut head in &mut heads {
        head.scale = Vec3::splat(0.001);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewmodel_hangs_so_its_eyes_are_the_camera() {
        let turn = Quat::from_rotation_y(std::f32::consts::PI);
        let root = Transform::from_translation(-(turn * EYES)).with_rotation(turn);
        assert!(root.transform_point(EYES).length() < 1e-5);
        assert!(
            (root.rotation * Vec3::Z).dot(Vec3::NEG_Z) > 0.999,
            "the model's forward is the camera's"
        );
    }

    /// At any FOV, a hand in stretched first-person space lands on the pixel
    /// it would at 45°, instead of drifting in toward the crosshair.
    #[test]
    fn the_arms_keep_their_place_on_screen_at_any_fov() {
        use bevy::camera::CameraProjection;
        let on_screen = |fov: f32, point: Vec3| {
            let projection = PerspectiveProjection {
                fov,
                aspect_ratio: 16.0 / 9.0,
                ..default()
            };
            projection
                .get_clip_from_view()
                .project_point3(point)
                .truncate()
        };
        let hand = Vec3::new(0.17, -0.14, -0.46);
        let framed = on_screen(FRAMED_FOV, hand);
        for degrees in [30.0_f32, 60.0, 90.0] {
            let fov = degrees.to_radians();
            let stretched = on_screen(fov, fov_stretch(fov) * hand);
            assert!(
                stretched.abs_diff_eq(framed, 1e-4),
                "{degrees}°: {stretched} vs {framed}"
            );
        }
        assert!(
            on_screen(90f32.to_radians(), hand).x < framed.x * 0.8,
            "unstretched, it drifts in"
        );
    }

    #[test]
    fn only_your_camera_gets_arms_and_they_never_cross_the_wire() {
        let mut app = App::new();
        app.add_systems(Update, (spawn_viewmodel, tag_viewmodel_parts).chain());
        app.world_mut().insert_resource(ChemistAssets {
            model: Handle::default(),
            animation_graph: Handle::default(),
            animation_nodes: [AnimationNodeIndex::new(0); CharacterAnimation::COUNT * 2],
        });
        let chemist = app.world_mut().spawn_empty().id();
        let camera = app.world_mut().spawn(PlayerCamera { chemist }).id();
        app.update();

        let mut roots = app
            .world_mut()
            .query_filtered::<(&ChildOf, Has<bevy_replicon::prelude::Replicated>), With<Viewmodel>>(
            );
        let found: Vec<_> = roots.iter(app.world()).collect();
        assert_eq!(found.len(), 1);
        let space = found[0].0.parent();
        assert!(app.world().get::<ViewmodelSpace>(space).is_some());
        assert_eq!(app.world().get::<ChildOf>(space).unwrap().parent(), camera);
        assert!(!found[0].1, "presentation only");

        // A hand joint spawned under it is tagged as the viewmodel's.
        let root = app
            .world_mut()
            .query_filtered::<Entity, With<Viewmodel>>()
            .single(app.world())
            .unwrap();
        let hand = app
            .world_mut()
            .spawn((Name::new("hand.L"), ChildOf(root)))
            .id();
        app.update();
        assert!(matches!(
            app.world().get::<ViewmodelHand>(hand),
            Some(ViewmodelHand(Hand::Left))
        ));
    }
}
