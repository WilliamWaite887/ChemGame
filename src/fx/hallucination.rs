//! Things that are not there.
//!
//! A hallucinating chemist hears sounds with no source, glimpses a figure at
//! the edge of vision that is gone when they look, and, far enough gone,
//! hears the glassware talk. Paranoia gets only the footsteps behind you.
//!
//! All of it follows the brief in `docs/chemical-character-animation-plan.md`:
//! local presentation only. Nothing here is `Replicated` or written to the
//! authority, so no AI hears a phantom footstep, and input is never touched.
//! Everything is torn down the moment the status clears.

use std::time::Duration;

use bevy::audio::{Pitch, Volume};
use bevy::prelude::*;
use chem_sim::StatusKind;
use rand::prelude::*;

use crate::audio::{Sfx, WorldSfx};
use crate::body::Bloodstream;
use crate::character_animation::CharacterAnimation;
use crate::containers::{Container, HeldBy, InSlot, Stored};
use crate::crew::{CrewAssets, CrewMember};
use crate::interaction::authority_segment_blocked;
use crate::lab::Solid;
use crate::player::{LocalPlayer, PlayerCamera};
use crate::speech::{speech_seconds, Speech, SpeechTone};
use crate::stagecraft::{ActionKind, Performance};
use crate::AppState;

/// Figures need a real dose, not a whiff off a puddle.
const FIGURE_THRESHOLD: f32 = 1.0;
/// Talking glassware and swatting at phantoms: mindbreaker, a psicodine
/// overdose, strong mushrooms.
const GOOFY_THRESHOLD: f32 = 1.8;
const FIGURE_LIFETIME: f32 = 3.0;
const FIGURE_FADE_IN: f32 = 0.3;
const FIGURE_FADE_OUT: f32 = 0.15;
const FIGURE_ALPHA: f32 = 0.9;
/// Looking straight at it, or walking up to it, is what makes it go.
const GAZE_VANISH_DEGREES: f32 = 18.0;
const NEAR_VANISH: f32 = 2.5;
/// Close enough that a far-gone chemist lunges at it as it goes.
const SWAT_RANGE: f32 = 4.0;
const STEP_GAP: f32 = 0.45;
/// `speech::HEAD_HEIGHT` is added to every speaker; this puts a beaker's
/// bubble just above the beaker rather than a head-height above it.
const THING_LIFT: f32 = -0.53;

const THING_LINES: [&str; 6] = [
    "psst. drink me.",
    "I know what you put in me.",
    "Careful. I bruise.",
    "We've been talking about you.",
    "Is it warm in here, or is it me?",
    "Pour me somewhere nice.",
];
const CREW_LINES: [&str; 6] = [
    "We all saw that.",
    "You have such lovely hands.",
    "Is the floor supposed to hum?",
    "Don't turn around.",
    "The beakers told us everything.",
    "Why are you looking at me like that?",
];

pub(super) fn register(app: &mut App) {
    app.init_resource::<Haunting>().add_systems(
        Update,
        (
            phantom_sounds,
            summon_phantom,
            watch_phantoms,
            dress_phantoms,
            animate_phantoms,
            talking_things,
            follow_speakers,
            ring_concussion,
            banish,
        )
            .run_if(in_state(AppState::Playing)),
    );
}

#[derive(Resource, Default)]
struct Haunting {
    /// Elapsed-time deadlines. Zero means not armed, so onset arms a short
    /// first gap rather than firing on the very first frame.
    next_sound: f32,
    next_figure: f32,
    next_voice: f32,
    /// Sounds still to come in a script, each with when and where.
    queued: Vec<(f32, Sfx, Vec3)>,
    concussed: bool,
    /// One shared unlit material for every phantom mesh, so fading the
    /// figure is one alpha write. There is never more than one figure.
    silhouette: Option<Handle<StandardMaterial>>,
}

#[derive(Component)]
struct Phantom {
    born: f32,
    vanishing: Option<f32>,
    graph: Handle<AnimationGraph>,
    idle: AnimationNodeIndex,
}

/// A local stand-in that "says" a line over something real. It carries
/// `Speech` so the ordinary bubble pipeline draws it, and it is not
/// `Replicated`, so even a host never sends the line anywhere.
#[derive(Component)]
struct PhantomSpeaker {
    follow: Entity,
    lift: f32,
    until: f32,
}

/// Arms on onset, then reports whether the deadline has passed.
fn due(deadline: &mut f32, now: f32, first: f32) -> bool {
    if *deadline == 0.0 {
        *deadline = now + first;
        return false;
    }
    now >= *deadline
}

/// Stronger doses haunt more often.
fn gap(rng: &mut impl Rng, low: f32, high: f32, intensity: f32) -> f32 {
    rng.random_range(low..high) / (1.0 + 0.3 * intensity.clamp(0.0, 3.0))
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Somewhere you are not looking: within `spread` degrees of straight behind.
fn behind(camera: &Transform, spread: f32, rng: &mut impl Rng) -> Vec3 {
    let back = flat(*camera.back()).normalize_or(Vec3::Z);
    let direction = Quat::from_rotation_y(rng.random_range(-spread..spread).to_radians()) * back;
    camera.translation + direction * rng.random_range(3.0..6.0) - Vec3::Y * 0.8
}

fn still_behind(camera: &Transform, spot: Vec3) -> bool {
    flat(*camera.forward()).dot(flat(spot - camera.translation).normalize_or_zero()) < 0.2
}

/// One phantom event, as delays from now. Footsteps come closer, then stop.
fn script(rng: &mut impl Rng, camera: &Transform, footsteps_only: bool) -> Vec<(f32, Sfx, Vec3)> {
    let spot = behind(camera, if footsteps_only { 40.0 } else { 100.0 }, rng);
    let roll = if footsteps_only {
        0
    } else {
        rng.random_range(0..10)
    };
    match roll {
        0..=3 => {
            let step = if rng.random_bool(0.5) {
                Sfx::FootstepFloor
            } else {
                Sfx::FootstepMetal
            };
            let closer = flat(camera.translation - spot).normalize_or_zero() * 0.6;
            (0..rng.random_range(2..=4))
                .map(|i| (i as f32 * STEP_GAP, step, spot + closer * i as f32))
                .collect()
        }
        4 | 5 => vec![(0.0, Sfx::GlassClunk, spot)],
        6 => vec![(0.0, Sfx::Splash, spot)],
        7 => vec![(0.0, Sfx::DoorOpen, spot), (1.3, Sfx::DoorClosed, spot)],
        8 => vec![(0.0, Sfx::Speak, spot)],
        _ => vec![(
            0.0,
            if rng.random_bool(0.5) {
                Sfx::Cough
            } else {
                Sfx::RadioBlip
            },
            spot,
        )],
    }
}

/// Written straight to this peer's `WorldSfx` reader, the same thing the
/// host's own `fanout_world_sfx` does, and never to `EmitWorldSfx`, so it
/// never reaches the wire.
fn phantom_sounds(
    time: Res<Time>,
    mut haunting: ResMut<Haunting>,
    local: Query<&Bloodstream, With<LocalPlayer>>,
    camera: Query<&Transform, With<PlayerCamera>>,
    mut sounds: MessageWriter<WorldSfx>,
) {
    let now = time.elapsed_secs();
    let (Ok(blood), Ok(camera)) = (local.single(), camera.single()) else {
        return;
    };
    let mut rng = rand::rng();

    // Footsteps behind you stop the moment you turn to look.
    let turned = haunting.queued.iter().any(|(at, sound, spot)| {
        *at <= now
            && matches!(sound, Sfx::FootstepFloor | Sfx::FootstepMetal)
            && !still_behind(camera, *spot)
    });
    if turned {
        haunting
            .queued
            .retain(|(_, sound, _)| !matches!(sound, Sfx::FootstepFloor | Sfx::FootstepMetal));
    }
    haunting.queued.retain(|&(at, sound, position)| {
        if at > now {
            return true;
        }
        sounds.write(WorldSfx {
            sound,
            variant: rand::random(),
            position,
        });
        false
    });

    let hallucinating = blood.0.status(StatusKind::Hallucinating).intensity;
    let paranoid = blood.0.status(StatusKind::Paranoid).intensity;
    if hallucinating <= 0.0 && paranoid <= 0.0 {
        haunting.next_sound = 0.0;
        haunting.queued.clear();
        return;
    }
    let first = rng.random_range(1.5..3.0);
    if !due(&mut haunting.next_sound, now, first) {
        return;
    }
    haunting.next_sound = now + gap(&mut rng, 4.0, 10.0, hallucinating.max(paranoid));
    let events = script(&mut rng, camera, hallucinating <= 0.0);
    haunting.queued.extend(
        events
            .into_iter()
            .map(|(delay, sound, spot)| (now + delay, sound, spot)),
    );
}

/// 5-9 m out, 45-70 degrees off where you are looking, on your own floor.
fn phantom_spot(camera: &Transform, feet_y: f32, rng: &mut impl Rng) -> Vec3 {
    let forward = flat(*camera.forward()).normalize_or(Vec3::NEG_Z);
    let side = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
    let turn = Quat::from_rotation_y(rng.random_range(45.0f32..70.0).to_radians() * side);
    (camera.translation + turn * forward * rng.random_range(5.0..9.0)).with_y(feet_y)
}

fn phantom_should_vanish(camera: &Transform, spot: Vec3, age: f32) -> bool {
    let to = flat(spot - camera.translation);
    age >= FIGURE_LIFETIME
        || to.length() < NEAR_VANISH
        || flat(*camera.forward()).angle_between(to) < GAZE_VANISH_DEGREES.to_radians()
}

#[allow(clippy::too_many_arguments)]
fn summon_phantom(
    mut commands: Commands,
    time: Res<Time>,
    mut haunting: ResMut<Haunting>,
    assets: Option<Res<CrewAssets>>,
    capture: Option<Res<crate::capture::CaptureState>>,
    local: Query<(&Bloodstream, &Transform), With<LocalPlayer>>,
    camera: Query<&Transform, With<PlayerCamera>>,
    solids: Query<(&Transform, &Solid)>,
    phantoms: Query<(), With<Phantom>>,
) {
    let now = time.elapsed_secs();
    let (Some(assets), Ok((blood, body)), Ok(camera)) = (assets, local.single(), camera.single())
    else {
        return;
    };
    let intensity = blood.0.status(StatusKind::Hallucinating).intensity;
    if intensity < FIGURE_THRESHOLD || crate::capture::clean_camera(capture.as_deref()) {
        haunting.next_figure = 0.0;
        return;
    }
    let mut rng = rand::rng();
    let first = rng.random_range(2.0..4.0);
    if !phantoms.is_empty() || !due(&mut haunting.next_figure, now, first) {
        return;
    }
    let eye = camera.translation;
    // Never through a wall: a figure you could not actually see is no figure.
    // If every try is blocked it stays due and tries again next frame.
    let Some(spot) = (0..6)
        .map(|_| phantom_spot(camera, body.translation.y, &mut rng))
        .find(|spot| {
            let chest = *spot + Vec3::Y * 0.5;
            !solids.iter().any(|(transform, solid)| {
                authority_segment_blocked(eye, chest, transform.translation, solid.half_extents)
            })
        })
    else {
        return;
    };
    haunting.next_figure = now + gap(&mut rng, 6.0, 14.0, intensity);
    let (scene, graph, idle) = assets.phantom(CharacterAnimation::Idle);
    let to_eye = eye - spot;
    commands.spawn((
        Name::new("Hallucinated figure"),
        WorldAssetRoot(scene),
        Transform::from_translation(spot)
            .with_rotation(Quat::from_rotation_y(to_eye.x.atan2(to_eye.z))),
        // Shown once its meshes wear the silhouette, never in the herald's
        // own colours for a frame.
        Visibility::Hidden,
        Phantom {
            born: now,
            vanishing: None,
            graph,
            idle,
        },
        crate::until_we_leave_the_lab(),
    ));
}

fn phantom_root(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    is_root: impl Fn(Entity) -> bool,
) -> Option<Entity> {
    for _ in 0..64 {
        if is_root(entity) {
            return Some(entity);
        }
        entity = parents.get(entity).ok()?.parent();
    }
    None
}

fn dress_phantoms(
    mut commands: Commands,
    mut haunting: ResMut<Haunting>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    meshes: Query<Entity, Added<MeshMaterial3d<StandardMaterial>>>,
    parents: Query<&ChildOf>,
    mut phantoms: Query<&mut Visibility, With<Phantom>>,
) {
    for mesh in &meshes {
        let Some(root) = phantom_root(mesh, &parents, |e| phantoms.contains(e)) else {
            continue;
        };
        let silhouette = haunting
            .silhouette
            .get_or_insert_with(|| {
                materials.add(StandardMaterial {
                    base_color: Color::srgba(0.01, 0.01, 0.015, 0.0),
                    unlit: true,
                    alpha_mode: AlphaMode::Blend,
                    ..default()
                })
            })
            .clone();
        commands.entity(mesh).insert(MeshMaterial3d(silhouette));
        if let Ok(mut visibility) = phantoms.get_mut(root) {
            *visibility = Visibility::Inherited;
        }
    }
}

/// Stands idle, so it never T-poses.
fn animate_phantoms(
    mut commands: Commands,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    phantoms: Query<&Phantom>,
) {
    for (entity, mut player) in &mut players {
        let Some(phantom) = phantom_root(entity, &parents, |e| phantoms.contains(e))
            .and_then(|root| phantoms.get(root).ok())
        else {
            continue;
        };
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(&mut player, phantom.idle, Duration::ZERO)
            .repeat();
        commands
            .entity(entity)
            .insert((AnimationGraphHandle(phantom.graph.clone()), transitions));
    }
}

/// Fades the figure in, and out the instant you look at it or close on it.
#[allow(clippy::type_complexity)]
fn watch_phantoms(
    mut commands: Commands,
    time: Res<Time>,
    haunting: Res<Haunting>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    camera: Query<&Transform, With<PlayerCamera>>,
    local: Query<(Entity, &Bloodstream, Has<Performance>), With<LocalPlayer>>,
    mut phantoms: Query<(Entity, &Transform, &mut Phantom), Without<PlayerCamera>>,
) {
    let now = time.elapsed_secs();
    let Ok(camera) = camera.single() else {
        return;
    };
    for (entity, transform, mut phantom) in &mut phantoms {
        let fade = match phantom.vanishing {
            None => {
                if phantom_should_vanish(camera, transform.translation, now - phantom.born) {
                    phantom.vanishing = Some(now);
                    let near =
                        flat(transform.translation - camera.translation).length() < SWAT_RANGE;
                    if let Ok((chemist, blood, busy)) = local.single() {
                        let far_gone =
                            blood.0.status(StatusKind::Hallucinating).intensity >= GOOFY_THRESHOLD;
                        if near && far_gone && !busy {
                            // Swatting at nothing. Visual only: no strike is
                            // requested, and `Performance` never replicates.
                            commands
                                .entity(chemist)
                                .insert(Performance::local(ActionKind::Punch));
                        }
                    }
                }
                (now - phantom.born) / FIGURE_FADE_IN
            }
            Some(since) => {
                if now - since >= FIGURE_FADE_OUT {
                    commands.entity(entity).try_despawn();
                    continue;
                }
                1.0 - (now - since) / FIGURE_FADE_OUT
            }
        };
        let material = haunting
            .silhouette
            .as_ref()
            .and_then(|handle| materials.get_mut(handle));
        if let Some(mut material) = material {
            material.base_color = material
                .base_color
                .with_alpha(FIGURE_ALPHA * fade.clamp(0.0, 1.0));
        }
    }
}

fn pick_line(rng: &mut impl Rng, lines: &[&'static str]) -> &'static str {
    lines[rng.random_range(0..lines.len())]
}

/// Something you can see says something it did not.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn talking_things(
    mut commands: Commands,
    time: Res<Time>,
    mut haunting: ResMut<Haunting>,
    local: Query<&Bloodstream, With<LocalPlayer>>,
    camera: Query<&Transform, With<PlayerCamera>>,
    solids: Query<(&Transform, &Solid)>,
    crew: Query<(Entity, &Transform), (With<CrewMember>, Without<Speech>)>,
    things: Query<
        (Entity, &Transform),
        (
            With<Container>,
            Without<HeldBy>,
            Without<Stored>,
            Without<InSlot>,
        ),
    >,
    speakers: Query<(), With<PhantomSpeaker>>,
) {
    let now = time.elapsed_secs();
    let (Ok(blood), Ok(camera)) = (local.single(), camera.single()) else {
        return;
    };
    let intensity = blood.0.status(StatusKind::Hallucinating).intensity;
    if intensity < GOOFY_THRESHOLD {
        haunting.next_voice = 0.0;
        return;
    }
    let mut rng = rand::rng();
    let first = rng.random_range(3.0..6.0);
    if !speakers.is_empty() || !due(&mut haunting.next_voice, now, first) {
        return;
    }
    // Rescheduled before looking, so an empty room is not searched every frame.
    haunting.next_voice = now + gap(&mut rng, 8.0, 16.0, intensity);

    let eye = camera.translation;
    let forward = *camera.forward();
    let seen = |spot: Vec3, range: f32| {
        let to = spot - eye;
        to.length() < range
            && forward.dot(to.normalize_or_zero()) > 0.6
            && !solids.iter().any(|(transform, solid)| {
                authority_segment_blocked(eye, spot, transform.translation, solid.half_extents)
            })
    };
    let nearest = |found: Vec<(Entity, Vec3)>| {
        found.into_iter().min_by(|a, b| {
            eye.distance_squared(a.1)
                .total_cmp(&eye.distance_squared(b.1))
        })
    };
    let thing = nearest(
        things
            .iter()
            .map(|(e, t)| (e, t.translation))
            .filter(|(_, at)| seen(*at, 4.0))
            .collect(),
    );
    let person = nearest(
        crew.iter()
            .map(|(e, t)| (e, t.translation))
            .filter(|(_, at)| seen(*at + Vec3::Y * 0.78, 9.0))
            .collect(),
    );
    let thing = thing.filter(|_| person.is_none() || rng.random_bool(0.5));
    let (follow, at, lift, text, tone) = if let Some((entity, at)) = thing {
        let line = pick_line(&mut rng, &THING_LINES);
        (entity, at, THING_LIFT, line, SpeechTone::Friendly)
    } else if let Some((entity, at)) = person {
        let line = pick_line(&mut rng, &CREW_LINES);
        (entity, at, 0.0, line, SpeechTone::Wary)
    } else {
        return;
    };
    commands.spawn((
        Transform::from_translation(at + Vec3::Y * lift),
        Speech {
            text: text.to_string(),
            tone,
        },
        PhantomSpeaker {
            follow,
            lift,
            until: now + speech_seconds(text),
        },
        crate::until_we_leave_the_lab(),
    ));
}

fn follow_speakers(
    mut commands: Commands,
    time: Res<Time>,
    mut speakers: Query<(Entity, &mut Transform, &PhantomSpeaker)>,
    targets: Query<&Transform, Without<PhantomSpeaker>>,
) {
    let now = time.elapsed_secs();
    for (entity, mut transform, speaker) in &mut speakers {
        match targets.get(speaker.follow) {
            Ok(target) if now < speaker.until => {
                transform.translation = target.translation + Vec3::Y * speaker.lift;
            }
            _ => commands.entity(entity).try_despawn(),
        }
    }
}

/// The high whine after a knock to the head, once, on onset.
fn ring_concussion(
    mut commands: Commands,
    mut haunting: ResMut<Haunting>,
    mut pitches: ResMut<Assets<Pitch>>,
    local: Query<&Bloodstream, With<LocalPlayer>>,
) {
    let concussed = local
        .single()
        .is_ok_and(|blood| blood.0.status(StatusKind::Concussed).intensity > 0.0);
    if concussed && !haunting.concussed {
        commands.spawn((
            AudioPlayer::<Pitch>(pitches.add(Pitch::new(3600.0, Duration::from_secs_f32(2.5)))),
            PlaybackSettings::DESPAWN.with_volume(Volume::Linear(0.05)),
            crate::until_we_leave_the_lab(),
        ));
    }
    haunting.concussed = concussed;
}

/// Clearing the status clears everything it conjured.
fn banish(
    mut commands: Commands,
    mut haunting: ResMut<Haunting>,
    local: Query<&Bloodstream, With<LocalPlayer>>,
    conjured: Query<Entity, Or<(With<Phantom>, With<PhantomSpeaker>)>>,
) {
    let hallucinating = local
        .single()
        .is_ok_and(|blood| blood.0.status(StatusKind::Hallucinating).intensity > 0.0);
    if hallucinating {
        return;
    }
    for entity in &conjured {
        commands.entity(entity).try_despawn();
    }
    haunting.next_figure = 0.0;
    haunting.next_voice = 0.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;

    #[test]
    fn a_figure_always_appears_off_to_the_side_at_a_distance() {
        let mut rng = rand::rng();
        let camera =
            Transform::from_xyz(2.0, 1.6, -3.0).looking_to(Vec3::new(1.0, -0.2, 0.4), Vec3::Y);
        let forward = flat(*camera.forward());
        for _ in 0..200 {
            let spot = phantom_spot(&camera, 0.9, &mut rng);
            let to = flat(spot - camera.translation);
            let degrees = forward.angle_between(to).to_degrees();
            assert!((44.9..=70.1).contains(&degrees), "{degrees} off forward");
            assert!(
                (4.99..=9.01).contains(&to.length()),
                "{} m out",
                to.length()
            );
            assert_eq!(spot.y, 0.9);
            assert!(
                !phantom_should_vanish(&camera, spot, 0.0),
                "gone on arrival"
            );
        }
    }

    #[test]
    fn a_figure_vanishes_when_looked_at_approached_or_old() {
        let camera = Transform::from_xyz(0.0, 1.6, 0.0);
        let aside = Vec3::new(-6.0, 0.9, -4.0);
        assert!(!phantom_should_vanish(&camera, aside, 1.0));
        assert!(phantom_should_vanish(&camera, aside, FIGURE_LIFETIME));
        let looked_at = camera.looking_at(Vec3::new(aside.x, 1.6, aside.z), Vec3::Y);
        assert!(phantom_should_vanish(&looked_at, aside, 1.0));
        assert!(phantom_should_vanish(
            &camera,
            Vec3::new(-1.5, 0.9, -1.0),
            1.0
        ));
    }

    #[test]
    fn footsteps_start_behind_you() {
        let mut rng = rand::rng();
        let camera = Transform::from_xyz(0.0, 1.6, 0.0);
        for _ in 0..50 {
            for (_, sound, spot) in script(&mut rng, &camera, true) {
                assert!(matches!(sound, Sfx::FootstepFloor | Sfx::FootstepMetal));
                assert!(still_behind(&camera, spot));
            }
        }
    }

    /// The things a hallucination conjures are local, and gone with it.
    #[test]
    fn talking_glassware_is_local_and_leaves_with_the_status() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                250,
            )))
            .init_resource::<Haunting>()
            .add_systems(Update, (talking_things, follow_speakers, banish).chain());
        let mut blood = chem_sim::Bloodstream::default();
        blood.add_status(StatusKind::Hallucinating, 600.0, 3.0);
        let chemist = app
            .world_mut()
            .spawn((LocalPlayer, Bloodstream(blood)))
            .id();
        app.world_mut()
            .spawn((PlayerCamera { chemist }, Transform::from_xyz(0.0, 1.6, 0.0)));
        app.world_mut().spawn((
            Container::new(crate::containers::ContainerKind::Beaker),
            Transform::from_xyz(0.0, 1.0, -2.0),
        ));

        // A line only lasts a few seconds, so look on every tick.
        let mut found = Vec::new();
        for _ in 0..40 {
            app.update();
            found = app
                .world_mut()
                .query_filtered::<Has<bevy_replicon::prelude::Replicated>, With<PhantomSpeaker>>()
                .iter(app.world())
                .collect::<Vec<_>>();
            if !found.is_empty() {
                break;
            }
        }
        assert_eq!(found, vec![false], "one local, unreplicated speaker");

        app.world_mut()
            .entity_mut(chemist)
            .insert(Bloodstream(chem_sim::Bloodstream::default()));
        app.update();
        app.update();
        let left = app
            .world_mut()
            .query_filtered::<(), With<PhantomSpeaker>>()
            .iter(app.world())
            .count();
        assert_eq!(left, 0);
    }
}
