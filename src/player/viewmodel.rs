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

use bevy::camera::visibility::NoFrustumCulling;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;

use super::{ChemistAssets, LocalPlayer, PlayerCamera, WornLook};
use crate::body::{Bloodstream, Body};
use crate::character_animation::CharacterAnimation;
use crate::containers::Hand;
use crate::crew::{appearance::CrewSpecies, CrewAppearance};

/// Where each species' eyes are in its own model space (glTF, +Z forward),
/// from the eye objects in `npc_crew_geometry.py` (y = Blender z - 0.93,
/// z = -Blender y). The viewmodel hangs so this point is the camera, which
/// `follow_chemist` raises or lowers with the species' height. The Loop has no
/// eyes; its point is the middle of the sensory ring.
fn eyes(species: CrewSpecies) -> Vec3 {
    match species {
        CrewSpecies::HumanMasculine | CrewSpecies::HumanFeminine => Vec3::new(0.0, 0.712, 0.146),
        CrewSpecies::Brine => Vec3::new(0.0, 0.525, 0.195),
        CrewSpecies::Veil => Vec3::new(0.0, 0.808, 0.174),
        CrewSpecies::Cairn => Vec3::new(0.0, 0.938, 0.156),
        CrewSpecies::Loop => Vec3::new(0.0, 0.647, 0.10),
    }
}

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

/// The viewmodel's root. A child of [`ViewmodelSpace`]. Remembers its
/// species so its animation graph matches the scene.
#[derive(Component)]
pub(crate) struct Viewmodel(CrewSpecies);

/// One of the viewmodel's two hand joints, where your held item goes, and
/// how far [`frame_viewmodel`] has drawn the arms in (1 = not at all). The
/// squeeze narrows the hand too, so the item's seat beside the palm is widened
/// back by it, or a beaker would sink into the fingers.
#[derive(Component)]
pub(crate) struct ViewmodelHand(pub Hand, pub f32);

/// A held item's right edge sits this many pixels left of the condition
/// panel, and the left hand mirrors it.
const PANEL_GAP_PX: f32 = 6.0;
/// How much of a held item hangs below the bottom of the screen.
const BELOW_SCREEN: f32 = 0.25;
/// What a held weapon frames the arms as: a beaker, so they do not jump.
const REFERENCE_ITEM: (f32, f32) = (0.055, 0.13);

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
            frame_viewmodel,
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

/// Builds your arms from your own look once your camera and look both exist,
/// and rebuilds them if the look changes: on a client the look can arrive
/// after the camera.
fn spawn_viewmodel(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    cameras: Query<(Entity, &PlayerCamera)>,
    looks: Query<Ref<CrewAppearance>>,
    spaces: Query<(Entity, &ChildOf), With<ViewmodelSpace>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (camera, target) in &cameras {
        let Ok(look) = looks.get(target.chemist) else {
            continue;
        };
        let existing = spaces
            .iter()
            .find(|(_, parent)| parent.parent() == camera)
            .map(|(space, _)| space);
        if existing.is_some() && !look.is_changed() {
            continue;
        }
        if let Some(space) = existing {
            commands.entity(space).despawn();
        }
        let species = look.species;
        let eyes = eyes(species);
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
            Viewmodel(species),
            WorldAssetRoot(assets.model(species).scene.clone()),
            Transform::from_translation(-(turn * eyes)).with_rotation(turn),
            Visibility::Inherited,
            WornLook(*look),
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
    roots: &Query<&Viewmodel>,
) -> Option<CrewSpecies> {
    for _ in 0..64 {
        if let Ok(root) = roots.get(entity) {
            return Some(root.0);
        }
        entity = parents.get(entity).ok()?.parent();
    }
    None
}

/// Finds the hands and head as the scene spawns, and keeps its meshes from
/// casting a pair of disembodied arms' shadows onto the floor.
///
/// Also never frustum-culled: the crew rigs are many small skinned meshes,
/// culled against their rest pose, where a hand hangs at the hip far below
/// the view. Raised into frame by an animation, the arms were culled anyway
/// and only the held beaker drew.
fn tag_viewmodel_parts(
    mut commands: Commands,
    joints: Query<(Entity, &Name), Added<Name>>,
    meshes: Query<Entity, Added<Mesh3d>>,
    parents: Query<&ChildOf>,
    roots: Query<&Viewmodel>,
) {
    for (entity, name) in &joints {
        let part = match name.as_str() {
            "hand.R" => Some(ViewmodelHand(Hand::Right, 1.0)),
            "hand.L" => Some(ViewmodelHand(Hand::Left, 1.0)),
            "head" => None,
            _ => continue,
        };
        if under_viewmodel(entity, &parents, &roots).is_none() {
            continue;
        }
        match part {
            Some(hand) => commands.entity(entity).insert(hand),
            None => commands.entity(entity).insert(ViewmodelHead),
        };
    }
    for mesh in &meshes {
        if under_viewmodel(mesh, &parents, &roots).is_some() {
            commands.entity(mesh).insert((NotShadowCaster, NoFrustumCulling));
        }
    }
}

fn attach_viewmodel_animation(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    roots: Query<&Viewmodel>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, mut player) in &mut players {
        let Some(species) = under_viewmodel(entity, &parents, &roots) else {
            continue;
        };
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(
                &mut player,
                assets.animation_nodes[CharacterAnimation::Idle as usize],
                Duration::ZERO,
            )
            .repeat();
        commands.entity(entity).insert((
            AnimationGraphHandle(assets.model(species).animation_graph.clone()),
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

/// Where a held item's centre goes in first-person space, at `depth` in front
/// of the camera in a `width`x`height` pixel view: its right edge `edge` pixels
/// from the left, and [`BELOW_SCREEN`] of it under the bottom of the screen.
/// First-person space projects as [`FRAMED_FOV`] at any FOV.
fn hold_target(edge: f32, width: f32, height: f32, depth: f32, item: (f32, f32)) -> Vec2 {
    let (radius, tall) = item;
    let focal = height / 2.0 / (FRAMED_FOV / 2.0).tan();
    Vec2::new(
        (edge - width / 2.0) / focal * depth - radius,
        -(height / 2.0) / focal * depth + (0.5 - BELOW_SCREEN) * tall,
    )
}

/// Puts your held beaker in the same place on every species, screen and FOV:
/// its right edge a few pixels in from the condition panel and a quarter of
/// it below the screen, the left hand mirroring it. The species differ a lot
/// untouched: a Brine's width pushed its hands off the sides and a Cairn's
/// tall head left them under the screen.
///
/// The arms are drawn in and raised to put the beaker there, so the hand
/// still holds it. Measured from where the beaker actually is and eased
/// toward the target, and only while the arms are at rest: an action still
/// swings them from wherever this left them.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn frame_viewmodel(
    time: Res<Time>,
    me: Query<Entity, With<LocalPlayer>>,
    cameras: Query<&Camera, With<PlayerCamera>>,
    panels: Query<(&ComputedNode, &UiGlobalTransform), With<crate::ui::VitalsPanel>>,
    spaces: Query<(&ChildOf, &GlobalTransform), With<ViewmodelSpace>>,
    animations: Query<&ViewmodelAnimation>,
    items: Query<(
        &crate::containers::HeldBy,
        Option<&crate::containers::InventorySlot>,
        Option<&crate::containers::Container>,
    )>,
    visuals: Query<(&crate::containers::ContainerVisual, &GlobalTransform)>,
    mut roots: Query<(&ChildOf, &mut Transform), With<Viewmodel>>,
    mut hands: Query<&mut ViewmodelHand>,
) {
    let Ok(me) = me.single() else {
        return;
    };
    if animations
        .iter()
        .any(|animation| animation.current != CharacterAnimation::Idle)
    {
        return;
    }
    // The right hand's item if it has one, else the left's, mirrored.
    let held = visuals
        .iter()
        .filter_map(|(visual, at)| {
            let (holder, slot, container) = items.get(visual.0).ok()?;
            let hand = slot?.slot.hand()?;
            let item = container.map_or(REFERENCE_ITEM, |container| container.kind.dimensions());
            (holder.0 == me).then_some((hand, at.translation(), item))
        })
        .min_by_key(|(hand, _, _)| *hand != Hand::Right);
    let Some((hand, at, item)) = held else {
        return;
    };
    let side = match hand {
        Hand::Right => 1.0,
        Hand::Left => -1.0,
    };
    for (parent, mut root) in &mut roots {
        let Ok((camera, space)) = spaces.get(parent.parent()) else {
            continue;
        };
        let Some(view) = cameras
            .get(camera.parent())
            .ok()
            .and_then(Camera::physical_viewport_size)
        else {
            continue;
        };
        let (width, height) = (view.x as f32, view.y as f32);
        let panel = panels
            .single()
            .map_or(width - 296.0, |(node, at)| at.translation.x - node.size().x / 2.0);
        let local = space.affine().inverse().transform_point3(at);
        let depth = -local.z;
        let across = local.x * side;
        if depth < 0.05 || across < 0.01 {
            continue;
        }
        let target = hold_target(panel - PANEL_GAP_PX, width, height, depth, item);
        let ease = 1.0 - (-time.delta_secs() * 10.0).exp();
        let squeeze = root.scale.x;
        let wanted = (squeeze * target.x / across).clamp(0.3, 2.0);
        root.scale.x = squeeze.lerp(wanted, ease);
        root.translation.y += (target.y - local.y) * ease;
        for mut hand in &mut hands {
            hand.1 = root.scale.x;
        }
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
    fn viewmodel_queries_are_disjoint_at_runtime() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((
            spawn_viewmodel,
            tag_viewmodel_parts,
            attach_viewmodel_animation,
            frame_viewmodel,
        ));
        schedule.initialize(&mut world).unwrap();
    }

    #[test]
    fn the_viewmodel_hangs_so_its_eyes_are_the_camera() {
        let turn = Quat::from_rotation_y(std::f32::consts::PI);
        for species in CrewSpecies::ALL {
            let root = Transform::from_translation(-(turn * eyes(species))).with_rotation(turn);
            assert!(root.transform_point(eyes(species)).length() < 1e-5);
            assert!(
                (root.rotation * Vec3::Z).dot(Vec3::NEG_Z) > 0.999,
                "the model's forward is the camera's"
            );
        }
        // Each species' eyes sit at its own height, as the camera does.
        assert!(eyes(CrewSpecies::Cairn).y > eyes(CrewSpecies::HumanMasculine).y);
        assert!(eyes(CrewSpecies::HumanMasculine).y > eyes(CrewSpecies::Brine).y);
    }

    /// The held beaker lands where William put it: right edge a few pixels
    /// left of the condition panel, three quarters of it on screen.
    #[test]
    fn a_held_beaker_frames_just_inside_the_condition_panel() {
        use bevy::camera::CameraProjection;
        let (width, height) = (2560.0, 1440.0);
        let edge = width - 296.0 - PANEL_GAP_PX;
        let item = REFERENCE_ITEM;
        let depth = 0.3;
        let centre = hold_target(edge, width, height, depth, item);
        let projection = PerspectiveProjection {
            fov: FRAMED_FOV,
            aspect_ratio: width / height,
            ..default()
        };
        let pixel = |point: Vec3| {
            let ndc = projection.get_clip_from_view().project_point3(point);
            Vec2::new((ndc.x + 1.0) / 2.0 * width, (1.0 - ndc.y) / 2.0 * height)
        };
        let right = pixel(Vec3::new(centre.x + item.0, centre.y, -depth));
        assert!((right.x - edge).abs() < 0.5, "{right}");
        let top = pixel(Vec3::new(centre.x, centre.y + item.1 / 2.0, -depth)).y;
        let bottom = pixel(Vec3::new(centre.x, centre.y - item.1 / 2.0, -depth)).y;
        let on_screen = (height - top) / (bottom - top);
        assert!((on_screen - 0.75).abs() < 1e-3, "{on_screen}");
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
        app.world_mut().insert_resource(ChemistAssets::placeholder(
            Handle::default(),
            [AnimationNodeIndex::new(0); CharacterAnimation::COUNT * 2],
        ));
        let chemist = app.world_mut().spawn(CrewAppearance::default()).id();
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
            Some(ViewmodelHand(Hand::Left, _))
        ));

        // An arm mesh is never culled against its rest pose at the hip.
        let arm = app
            .world_mut()
            .spawn((Mesh3d(Handle::default()), ChildOf(root)))
            .id();
        app.update();
        assert!(app.world().get::<NoFrustumCulling>(arm).is_some());
    }
}
