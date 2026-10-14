//! Chemists with bodies.
//!
//! The simulation lives in `chem_sim::body`; this is the Bevy wrapper around
//! it. Everything here is entities, timers, messages and authority — the
//! arithmetic of being poisoned is deliberately somewhere a unit test can reach
//! without an `App`.
//!
//! Authority sits with the server, like every other mutation in the game. The
//! tick runs there and the result reaches clients as replicated components, so
//! there is nothing to predict and nothing to reconcile.

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::body::{Health, TICK_SECONDS};
use chem_sim::{metabolise, DamageKind, Route, Units};
use serde::{Deserialize, Serialize};

use crate::audio::{EmitWorldSfx, Sfx};
use crate::chem_data::ChemDb;
use crate::chem_world::{
    assess_exposure, order_authorizes_dose, spawn_puddle, ChemicalExposure, ExposureSource,
};
use crate::containers::{ArmedCharge, Container, ContainerKind, Hand, HeldBy, InventorySlot};
use crate::machines::{chemist_entity, ReactionsFired};
use crate::net::is_authority;
use crate::player::Chemist;
use crate::AppState;

mod recovery;

/// How much of a beaker or bottle one press swallows.
///
/// A mouthful rather than the lot: drinking 50u of something in one keypress
/// would make the syringe pointless and the mistake unrecoverable.
const SIP: Units = Units::whole(5);

/// A hand pour is large enough to matter and small enough to correct.
///
/// `pub(crate)` so `ContainerKind::application_dose` can return the same
/// value rather than a second, driftable copy of the number.
pub(crate) const HAND_TRANSFER: Units = Units::whole(10);

/// A sprayer trades volume for control: several aimed applications per bottle
/// and better absorption than a thrown splash.
///
/// `pub(crate)` for the same reason as [`HAND_TRANSFER`].
pub(crate) const SPRAY_DOSE: Units = Units::whole(3);

/// The Water Gun's own per-hit dose — weaker than [`SPRAY_DOSE`] on purpose,
/// the cheap sibling of the Pressure Sprayer. First-pass constant, not tuned.
pub(crate) const WATER_GUN_DOSE: Units = Units::whole(2);

/// Radius of the jet a Smoke Projector empties into, metres.
const PROJECTOR_FOOTPRINT: f32 = 0.75;

/// Ticks to run at most in one frame.
///
/// A frame that stalled — an asset load, a window drag, a client joining — must
/// not deliver twenty ticks of plasma at once. Clamping here rather than
/// relying on `Time<Fixed>`'s own catch-up keeps the limit somewhere it can be
/// reasoned about and tested.
const MAX_CATCHUP_TICKS: u32 = 3;

fn emit_world_sfx(sounds: &mut Option<ResMut<Messages<EmitWorldSfx>>>, sound: Sfx, position: Vec3) {
    if let Some(sounds) = sounds {
        sounds.write(EmitWorldSfx::new(sound, position));
    }
}

/// Fade completely to black before starting the five-second recovery wait.
const MEDBAY_FADE_SECONDS: f32 = 0.65;
const MEDBAY_SECONDS: f32 = 5.0;

/// Reputation lost for going down on shift. Matches `Outcome::Wrong`: it is the
/// same size of mistake.
///
/// `pub(crate)` since M12: `crew::handle_crew_collapse` reuses it for a crew
/// member going down in the lab, the same size of mistake either way.
pub(crate) const COLLAPSE_PENALTY: i32 = -3;

/// How hurt medical hands you back. Below `RECOVER`, so you are on your feet,
/// and not by much, so it is not a free heal.
const PATCHED_UP: Health = Units::whole(60);

pub struct BodyPlugin;

impl Plugin for BodyPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::spray::SprayPlugin);
        recovery::register(app);
        app.init_resource::<MetabolismClock>()
            .add_message::<ChemicalExposure>()
            .add_message::<EmitWorldSfx>()
            .add_client_message::<ConsumeRequested>(Channel::Ordered)
            .add_mapped_client_message::<ApplyHeldRequested>(Channel::Ordered)
            .add_systems(
                Update,
                (
                    (
                        handle_apply_held,
                        handle_consume,
                        run_metabolism,
                        forward_body_reactions.before(crate::hazards::ReactionHazards),
                        handle_chemical_incapacitation,
                        drop_items_when_knocked_down,
                        handle_collapse,
                        run_medbay_retrieval.run_if(crate::session::career_session),
                    )
                        .chain()
                        .run_if(is_authority),
                    // Drinking and applying stop while the pause menu is up;
                    // collapsing does not, since nothing about being paused
                    // makes a panel safe to leave open on a chemist who just
                    // went down.
                    (request_consume, request_apply_held, request_combine_hands)
                        .run_if(crate::settings::not_paused),
                    close_panel_on_collapse,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// How hurt a chemist is.
///
/// A newtype in the shape of `Buffer(Solution)`, and separate from
/// [`Bloodstream`] so the HUD can watch `Changed<Body>` without waking up every
/// time a reagent ticks down by 0.4u.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body(pub chem_sim::Vitals);

/// What is currently inside a chemist.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bloodstream(pub chem_sim::Bloodstream);

/// Drives the 2-second metabolism cycle.
///
/// A plain `Timer` in `Update` rather than a `FixedUpdate` schedule, and that
/// is a considered choice. `Time<Fixed>` is a single global: setting it to two
/// seconds would set it for anything that ever wants a fixed step later, and
/// metabolism's cadence is a gameplay number rather than the app's simulation
/// rate. It also keeps the headless tests honest — they drive `app.update()` in
/// a tight loop where microseconds of real time elapse, so a two-second fixed
/// system would essentially never fire.
#[derive(Resource)]
pub struct MetabolismClock(pub Timer);

impl Default for MetabolismClock {
    fn default() -> Self {
        MetabolismClock(Timer::from_seconds(TICK_SECONDS, TimerMode::Repeating))
    }
}

/// Drink or swallow whatever is in the named hand.
///
/// Carries the hand but *not* the actor: the sender's identity comes from the
/// connection, never from the message, so one client cannot make the other
/// chemist swallow something. Which of their own two hands they meant is
/// theirs to say.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct ConsumeRequested {
    pub hand: Hand,
}

/// Use what is in hand on what is under the crosshair.
///
/// Carries the target but *not* the actor, for the same reason
/// `InteractRequested` does not: a message that named its own actor would let
/// one client inject the other chemist by editing a field.
///
/// The server decides what the pair means. A syringe on a container draws; a
/// syringe on a body injects; a syringe on nothing injects you.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct ApplyHeldRequested {
    /// Which hand acts — the active one at the moment of the click.
    pub hand: Hand,
    #[entities]
    pub target: Option<Entity>,
    /// World-space camera hit, used when the application is a floor pour.
    pub point: Option<Vec3>,
    /// Camera direction is independent of crosshair focus, so spray can fire into open air.
    pub aim: Option<Vec3>,
    /// Authority-only payload at an already simulated impact. Never accepted from the wire.
    #[serde(skip)]
    pub(crate) spray_payload: Option<Entity>,
}

/// **R** - drink.
///
/// Deliberately its own key rather than sharing `E`. `E` already means "pick up
/// or use", and a misfire that made you drink the plasma you were reaching for
/// is not an acceptable failure mode of a button you press constantly.
fn request_consume(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Res<crate::settings::Settings>,
    players: Query<
        (
            &crate::interaction::InteractionMode,
            &crate::containers::ActiveHand,
        ),
        With<crate::player::LocalPlayer>,
    >,
    mut requests: MessageWriter<ConsumeRequested>,
) {
    if !crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::Drink,
        keys.just_pressed(settings.bindings.drink),
    ) {
        return;
    }
    // Not while a panel is open: R is a text-adjacent key and the panel has
    // focus.
    for (mode, active) in &players {
        if mode.is_roaming() {
            requests.write(ConsumeRequested { hand: active.0 });
        }
    }
}

/// **Left click** — use what is in the active hand on what you are looking at.
///
/// One button, because the active hand already answers "which hand". That
/// leaves right click free for something else entirely, and it keeps `E`
/// meaning what it always meant — "pick up, load this machine, or hand this
/// over" — rather than splitting into a per-hand pair.
///
/// `F` survives as the rebindable keyboard alias, so existing muscle memory,
/// the tutorial and the controller's Apply action all keep working. The mouse
/// button itself is not rebindable: every other `MouseButton` use in the game
/// is in menus, sliders and panels, so nothing during roaming competes for it.
fn request_apply_held(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    settings: Res<crate::settings::Settings>,
    cameras: Query<(&GlobalTransform, &crate::player::PlayerCamera)>,
    players: Query<
        (
            Entity,
            &crate::interaction::Focus,
            &crate::interaction::InteractionMode,
            &crate::containers::ActiveHand,
        ),
        With<crate::player::LocalPlayer>,
    >,
    mut requests: MessageWriter<ApplyHeldRequested>,
) {
    // Left click reaches `Action::UseHand` through `local_input::sample`; the
    // direct read here is the headless-test fallback for fixtures that omit
    // the plugin, exactly as the `F` alias is.
    let clicked = mouse
        .as_deref()
        .is_some_and(|mouse| mouse.just_pressed(MouseButton::Left));
    let use_hand = crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::UseHand,
        clicked || keys.just_pressed(settings.bindings.apply),
    );
    // `Apply` is the rebindable keyboard/Steam action and is also what the
    // controller action wheel exposes. `UseHand` is the mouse gesture. They
    // intentionally meet here, after the input layer has arbitrated ownership,
    // so either route produces exactly one gameplay request.
    let apply =
        crate::local_input::take_action(&mut input, crate::local_input::Action::Apply, false);
    if !use_hand && !apply {
        return;
    }
    for (player, focus, mode, active) in &players {
        if mode.is_roaming() {
            requests.write(ApplyHeldRequested {
                hand: active.0,
                target: focus.target,
                point: focus.point,
                aim: cameras
                    .iter()
                    .find(|(_, camera)| camera.chemist == player)
                    .map(|(transform, _)| *transform.forward()),
                spray_payload: None,
            });
        }
    }
}

/// **Right click** — use the active hand's item on the other hand's.
///
/// The gesture right click was freed up for. It needs no crosshair and no
/// target: both operands are already in your hands, so this is the one hand
/// verb that works with your back to the wall.
///
/// Not rebindable, for the same reason left click is not: `Bindings` is typed
/// `KeyCode` throughout, and nothing during roaming competes for the button.
fn request_combine_hands(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    players: Query<&crate::interaction::InteractionMode, With<crate::player::LocalPlayer>>,
    mut requests: MessageWriter<crate::machines::CombineHandsRequested>,
) {
    // As with left click, the direct read is only the headless-test fallback;
    // in the running game the bit arrives through `local_input::sample`.
    let clicked = mouse
        .as_deref()
        .is_some_and(|mouse| mouse.just_pressed(MouseButton::Right));
    if !crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::CombineHands,
        clicked,
    ) {
        return;
    }
    for mode in &players {
        if mode.is_roaming() {
            requests.write(crate::machines::CombineHandsRequested);
        }
    }
}

/// Draws into a syringe, or empties one into somebody.
///
/// The whole of the syringe's behaviour lives here, keyed off what is in hand
/// and what is being pointed at. Anything else in hand is ignored — the beaker
/// you are carrying is not a weapon.
pub(crate) fn handle_apply_held(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    transforms: Query<&Transform>,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    // `Entity` rides along so a cone spray can scan every body for candidates
    // via `bodies.iter()` without a second query — this function is already
    // at Bevy's system-parameter arity limit.
    mut bodies: Query<(Entity, &mut Body, &mut Bloodstream)>,
    // Carries the slot as well as the holder: with two hands, "what is this
    // player holding" has two answers, and the request names which one.
    held: Query<(Entity, &crate::containers::InventorySlot)>,
    mut containers: Query<&mut Container>,
    // Paired only because this system is at Bevy's parameter limit.
    (chemist_bodies, mut puddles, residue, chemical_surfaces): (
        Query<(), With<Chemist>>,
        Query<(Entity, &Transform, &mut crate::chem_world::ChemicalPuddle)>,
        Query<(
            Entity,
            &Transform,
            &crate::utility_ai::janitor::FloorResidue,
        )>,
        Query<
            (),
            Or<(
                With<crate::blob::BlobSite>,
                With<crate::changeling::ChangelingTissue>,
                With<crate::rogue_ai::AiDevice>,
            )>,
        >,
    ),
    test_subjects: Query<(), With<crate::character_lab::TestSubject>>,
    orders: Query<(
        &crate::orders::Order,
        Has<crate::orders::IllicitOrder>,
        Has<crate::orders::CrisisOrder>,
        Has<crate::orders::CounterOrder>,
    )>,
    crisis_targets: Query<(), With<crate::crisis::CrisisResponse>>,
    mut fired: MessageWriter<ReactionsFired>,
    mut exposures: MessageWriter<ChemicalExposure>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok(actor_transform) = transforms.get(player) else {
            continue;
        };
        let actor_position = actor_transform.translation;
        if !actor_position.is_finite() || request.point.is_some_and(|point| !point.is_finite()) {
            continue;
        }
        if request.spray_payload.is_none()
            && bodies
                .get(player)
                .is_ok_and(|(_, body, blood)| body.0.collapsed || blood.0.incapacitated())
        {
            continue;
        }
        // The held item has to be known before reach can be checked — a
        // confrontation item (a Syringe Gun, a Pressure Sprayer, a Water Gun)
        // reaches further than `ContainerKind::reach`'s ordinary hand-reach
        // default, and that per-item distance is not knowable until `kind` is.
        let Some(held_entity) = request
            .spray_payload
            .or_else(|| crate::containers::item_in_hand(player, request.hand, &held))
        else {
            continue;
        };
        let Ok(container) = containers.get(held_entity) else {
            continue;
        };
        let kind = container.kind;
        let impact = request.spray_payload.is_some();
        if (kind.is_spray() || kind == ContainerKind::SyringeGun) && !impact {
            let direction = request
                .aim
                .or_else(|| request.point.map(|p| p - actor_position))
                .or_else(|| {
                    request.target.and_then(|t| {
                        transforms
                            .get(t)
                            .ok()
                            .map(|at| at.translation - actor_position)
                    })
                })
                .unwrap_or(*actor_transform.forward());
            if let Ok(mut source) = containers.get_mut(held_entity) {
                if let Some(origin) = crate::spray::launch(
                    &mut commands,
                    &db,
                    player,
                    request.client_id,
                    held_entity,
                    request.hand,
                    actor_transform,
                    direction,
                    &mut source,
                ) {
                    emit_world_sfx(&mut sounds, Sfx::VentBlast, origin);
                }
            }
            continue;
        }

        // A chemical charge is sealed. F is deliberately not another way to
        // pour or splash its payload.
        if kind.charge_fuse().is_some() {
            continue;
        }

        // Focus and its mesh raycast live on the client. Re-establish their
        // reach/occlusion guarantees on the authority before splitting even a
        // hundredth of a unit from the held solution. Entity roots get a small
        // collider-centre allowance; floor points are exact ray hits.
        let reach = kind.reach();
        let endpoint = if let Some(target) = request.target {
            let Ok(target_transform) = transforms.get(target) else {
                continue;
            };
            let endpoint = target_transform.translation;
            if !impact
                && !crate::interaction::authority_target_in_reach(actor_position, endpoint, reach)
            {
                continue;
            }
            Some(endpoint)
        } else if let Some(point) = request.point {
            if !impact
                && !crate::interaction::authority_point_in_reach(actor_position, point, reach)
            {
                continue;
            }
            Some(point)
        } else {
            // A syringe deliberately injects its holder when no target or
            // floor hit was supplied.
            None
        };
        if !impact
            && endpoint.is_some_and(|endpoint| {
                solids.iter().any(|(transform, solid)| {
                    crate::interaction::authority_segment_blocked(
                        actor_position,
                        endpoint,
                        transform.translation,
                        solid.half_extents,
                    )
                })
            })
        {
            continue;
        }

        // A mop clears the nearest spill under it, a swipe at a time. It
        // holds nothing and never fills up: the spill is simply gone.
        if kind == ContainerKind::Mop {
            let Some(point) = request.point.filter(|_| request.target.is_none()) else {
                continue;
            };
            let nearest = puddles
                .iter()
                .filter(|(_, at, spill)| {
                    (at.translation.y - point.y).abs() < 0.5
                        && Vec2::new(at.translation.x - point.x, at.translation.z - point.z)
                            .length()
                            <= spill.radius + 0.25
                })
                .min_by(|(_, a, _), (_, b, _)| {
                    a.translation
                        .distance(point)
                        .total_cmp(&b.translation.distance(point))
                })
                .map(|(entity, ..)| entity);
            let nearest_residue = residue
                .iter()
                .filter(|(_, at, dirt)| {
                    (at.translation.y - point.y).abs() < 0.5
                        && crate::nav::flat_distance(at.translation, point) <= dirt.radius + 0.25
                })
                .min_by(|(_, a, _), (_, b, _)| {
                    a.translation
                        .distance(point)
                        .total_cmp(&b.translation.distance(point))
                });
            if let Some((entity, at, _)) = nearest_residue {
                let nearer = nearest
                    .and_then(|entity| puddles.get(entity).ok())
                    .is_none_or(|(_, puddle_at, _)| {
                        at.translation.distance(point) <= puddle_at.translation.distance(point)
                    });
                if nearer {
                    commands.entity(entity).despawn();
                    emit_world_sfx(&mut sounds, Sfx::Splash, point);
                    continue;
                }
            }
            let Some(Ok((_, _, mut spill))) = nearest.map(|spill| puddles.get_mut(spill)) else {
                continue;
            };
            let _ = spill.solution.take(HAND_TRANSFER);
            emit_world_sfx(&mut sounds, Sfx::Splash, point);
            continue;
        }

        if !matches!(kind, ContainerKind::Syringe | ContainerKind::SyringeGun) {
            // A pill has no open liquid surface; R remains its only deliberate
            // use. Beakers and bottles share the hand-pour interaction.
            if matches!(
                kind,
                ContainerKind::Pill | ContainerKind::Patch | ContainerKind::SmokeProjector
            ) {
                continue;
            }

            // Filling another container is always a precise, single-target
            // pour, even for a cone-spray item — aiming a hose into someone's
            // beaker is still aiming at one thing, not spraying an area.
            if let Some(target) = request
                .target
                .filter(|target| *target != held_entity && containers.contains(*target))
            {
                let space = containers
                    .get(target)
                    .map(|container| container.solution.available_volume())
                    .unwrap_or(Units::ZERO);
                let amount = kind.application_dose().min(space);
                if !amount.is_positive() {
                    continue;
                }
                let mut moved = containers
                    .get_mut(held_entity)
                    .map(|mut source| source.mutate(&db, |solution| solution.split(amount)).0)
                    .unwrap_or_else(|_| chem_sim::Solution::unbounded());
                if moved.is_empty() {
                    continue;
                }
                if let Ok(mut destination) = containers.get_mut(target) {
                    let (_, report) = destination.mutate(&db, |solution| {
                        let destination_volume = solution.total_volume().as_f32();
                        let moved_volume = moved.total_volume().as_f32();
                        let combined = destination_volume + moved_volume;
                        if combined > 0.0 {
                            solution.temperature.0 = (solution.temperature.0 * destination_volume
                                + moved.temperature.0 * moved_volume)
                                / combined;
                        }
                        let moved_volume = moved.total_volume();
                        let _ = moved.transfer_to(solution, moved_volume);
                    });
                    if let Some(message) = ReactionsFired::from_report(target, &report) {
                        fired.write(message);
                    }
                    crate::containers::note_loader(&mut commands, target, player);
                    if let Ok(transform) = transforms.get(target) {
                        emit_world_sfx(&mut sounds, Sfx::DirectPour, transform.translation);
                        if !impact {
                            crate::stagecraft::action(
                                &mut commands,
                                crate::stagecraft::ActionCue {
                                    actor: player,
                                    item: Some(held_entity),
                                    kind: crate::stagecraft::ActionKind::Pour,
                                    target: transform.translation,
                                },
                            );
                        }
                    }
                }
                continue;
            }

            // Exposed antagonist surfaces own their chemical response.
            if request
                .target
                .is_some_and(|target| chemical_surfaces.contains(target))
            {
                continue;
            }

            // Existing single-target behavior for SprayBottle and every
            // hand-pour item. If `target` were a container, the block above
            // already matched and `continue`d, so anything reaching here is
            // either a body, an inert machine/prop, or nothing at all.
            if let Some(target) = request.target.filter(|target| *target != held_entity) {
                if bodies.contains(target) {
                    let application = kind.application_dose();
                    let mut dose = containers
                        .get_mut(held_entity)
                        .map(|mut source| {
                            source.mutate(&db, |solution| solution.split(application)).0
                        })
                        .unwrap_or_else(|_| chem_sim::Solution::unbounded());
                    if dose.is_empty() {
                        continue;
                    }
                    let snapshot = dose.clone();
                    let Ok((_, mut body, mut blood)) = bodies.get_mut(target) else {
                        continue;
                    };
                    let route = if kind.is_spray() {
                        Route::Sprayed
                    } else {
                        Route::Touched
                    };
                    let assessment = assess_exposure(&snapshot, route, &body, &blood, &db);
                    let requested =
                        orders
                            .get(target)
                            .is_ok_and(|(order, illicit, crisis, counter)| {
                                !assessment.overdose
                                    && order_authorizes_dose(
                                        &snapshot,
                                        order,
                                        crate::orders::OrderKind::of(illicit, crisis, counter),
                                        &db,
                                    )
                            });
                    let crisis_care = crisis_targets.contains(target)
                        && assessment.helpful
                        && !assessment.illicit
                        && !assessment.overdose;
                    blood.0.receive(&mut dose, route, &mut body.0, &db);
                    exposures.write(ChemicalExposure {
                        actor: Some(player),
                        target,
                        route,
                        source: ExposureSource::Direct,
                        solution: snapshot,
                        authorized: target == player
                            || chemist_bodies.contains(target)
                            || test_subjects.contains(target)
                            || requested
                            || crisis_care,
                        helpful: assessment.helpful,
                        harmful: assessment.harmful,
                        illicit: assessment.illicit,
                        overdose: assessment.overdose,
                    });
                    if let Ok(transform) = transforms.get(target) {
                        emit_world_sfx(&mut sounds, Sfx::Splash, transform.translation);
                        if !impact {
                            crate::stagecraft::action(
                                &mut commands,
                                crate::stagecraft::ActionCue {
                                    actor: player,
                                    item: Some(held_entity),
                                    kind: crate::stagecraft::ActionKind::Splash
                                        .with_hand(request.hand),
                                    target: transform.translation,
                                },
                            );
                        }
                    }
                    continue;
                }

                // Looking at a machine or prop is not a floor pour.
                continue;
            }

            if let Some(point) = request.point {
                let application = kind.application_dose();
                let spilled = containers
                    .get_mut(held_entity)
                    .map(|mut source| source.mutate(&db, |solution| solution.split(application)).0)
                    .unwrap_or_else(|_| chem_sim::Solution::unbounded());
                if spawn_puddle(&mut commands, spilled, point, Some(player)).is_some() {
                    emit_world_sfx(&mut sounds, Sfx::Splash, point);
                }
            }
            continue;
        }

        // Pointing at a container means draw; anything else means inject.
        let drawing = request
            .target
            .is_some_and(|target| target != held_entity && containers.contains(target));

        if drawing {
            let source_entity = request.target.expect("a draw target was just checked");
            let space = {
                let syringe = containers
                    .get(held_entity)
                    .expect("the syringe was just checked");
                syringe.solution.available_volume()
            };
            if !space.is_positive() {
                continue;
            }

            // Proportional, because `transfer_to` is: you cannot syringe the
            // oxygen out of a mixed beaker and leave the sugar behind.
            let mut drawn = {
                let Ok(mut source) = containers.get_mut(source_entity) else {
                    continue;
                };
                source.mutate(&db, |solution| solution.split(space)).0
            };
            if drawn.is_empty() {
                continue;
            }
            if let Ok(mut syringe) = containers.get_mut(held_entity) {
                syringe.mutate(&db, |solution| {
                    let drawn_volume = drawn.total_volume();
                    let _ = drawn.transfer_to(solution, drawn_volume);
                });
                emit_world_sfx(&mut sounds, Sfx::SyringeDraw, actor_position);
            }
            continue;
        }

        // Injecting. The target is another chemist if one is under the
        // crosshair, otherwise yourself.
        let patient = match request.target {
            Some(target) if bodies.contains(target) => target,
            _ => player,
        };
        let Ok(mut syringe) = containers.get_mut(held_entity) else {
            continue;
        };
        let mut dose = syringe
            .mutate(&db, |solution| solution.split(solution.total_volume()))
            .0;
        if dose.total_volume().is_zero() {
            continue;
        }
        let snapshot = dose.clone();
        let Ok((_, mut body, mut blood)) = bodies.get_mut(patient) else {
            continue;
        };
        let assessment = assess_exposure(&snapshot, Route::Injected, &body, &blood, &db);
        let requested = orders
            .get(patient)
            .is_ok_and(|(order, illicit, crisis, counter)| {
                !assessment.overdose
                    && order_authorizes_dose(
                        &snapshot,
                        order,
                        crate::orders::OrderKind::of(illicit, crisis, counter),
                        &db,
                    )
            });
        let crisis_care = crisis_targets.contains(patient)
            && assessment.helpful
            && !assessment.illicit
            && !assessment.overdose;
        crate::interaction::observations::record(
            &mut commands,
            crate::interaction::observations::ActionCommitted::Applied {
                actor: player,
                item: held_entity,
                target: patient,
                solution: snapshot.clone(),
            },
        );
        blood
            .0
            .receive(&mut dose, Route::Injected, &mut body.0, &db);
        exposures.write(ChemicalExposure {
            actor: Some(player),
            target: patient,
            route: Route::Injected,
            source: ExposureSource::Direct,
            solution: snapshot,
            authorized: patient == player
                || chemist_bodies.contains(patient)
                || test_subjects.contains(patient)
                || requested
                || crisis_care,
            helpful: assessment.helpful,
            harmful: assessment.harmful,
            illicit: assessment.illicit,
            overdose: assessment.overdose,
        });
        if let Ok(transform) = transforms.get(patient) {
            emit_world_sfx(&mut sounds, Sfx::Inject, transform.translation);
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: player,
                    item: Some(held_entity),
                    kind: crate::stagecraft::ActionKind::Inject.with_hand(request.hand),
                    target: transform.translation,
                },
            );
        }
    }
}

fn handle_consume(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<ConsumeRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    transforms: Query<&Transform>,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut bodies: Query<(&mut Body, &mut Bloodstream)>,
    held: Query<(Entity, &crate::containers::InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut exposures: MessageWriter<ChemicalExposure>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((mut body, mut blood)) = bodies.get_mut(player) else {
            continue;
        };
        if body.0.collapsed || blood.0.incapacitated() {
            continue;
        }
        let Some(entity) = crate::containers::item_in_hand(player, request.hand, &held) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(entity) else {
            continue;
        };

        if let Some(fuse) = container.kind.charge_fuse() {
            let ahead = transforms
                .get(player)
                .map(|transform| transform.translation + transform.forward() * 0.45)
                .unwrap_or(Vec3::ZERO);
            let surfaces: Vec<_> = solids
                .iter()
                .map(|(t, s)| (t.translation, s.half_extents))
                .collect();
            let fallback = transforms.get(player).map_or(ahead, |t| t.translation);
            let position = crate::lab::resting_place(ahead, fallback, &surfaces)
                + Vec3::Y * crate::containers::set_down_lift(Some(&container));
            commands.entity(entity).remove::<HeldBy>().insert((
                ArmedCharge {
                    remaining_secs: fuse,
                    owner: player,
                },
                Transform::from_translation(position),
            ));
            commands.entity(entity).remove::<InventorySlot>();
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: player,
                    item: Some(entity),
                    kind: crate::stagecraft::ActionKind::Charge,
                    target: position,
                },
            );
            continue;
        }
        if container.kind == ContainerKind::SmokeProjector {
            let payload = container
                .mutate(&db, |solution| solution.split(solution.total_volume()))
                .0;
            let position = transforms
                .get(player)
                .map(|transform| transform.translation + transform.forward() * 0.8)
                .unwrap_or(Vec3::ZERO);
            if crate::hazards::spawn_smoke(
                &mut commands,
                crate::hazards::SmokeKind::Projector,
                PROJECTOR_FOOTPRINT,
                payload,
                Some(player),
                position,
            )
            .is_some()
            {
                emit_world_sfx(&mut sounds, Sfx::HazardSmoke, position);
            }
            continue;
        }
        // The gun is loaded, never drunk from: a filled syringe in the other
        // hand goes into the empty chamber, and the shot gives it back.
        if container.kind == ContainerKind::SyringeGun {
            if container.solution.is_empty() {
                if let Some(ammo) =
                    crate::containers::item_in_hand(player, request.hand.other(), &held)
                {
                    let loaded = containers
                        .get_mut(ammo)
                        .ok()
                        .filter(|c| c.kind == ContainerKind::Syringe && !c.solution.is_empty())
                        .map(|mut c| c.mutate(&db, |s| s.split(s.total_volume())).0);
                    if let Some(mut dose) = loaded {
                        commands.entity(ammo).despawn();
                        if let Ok(mut gun) = containers.get_mut(entity) {
                            gun.mutate(&db, |solution| {
                                let volume = dose.total_volume();
                                let _ = dose.transfer_to(solution, volume);
                            });
                            if let Ok(at) = transforms.get(player) {
                                emit_world_sfx(&mut sounds, Sfx::SyringeDraw, at.translation);
                            }
                        }
                    }
                }
            }
            continue;
        }
        if container.kind.is_spray() {
            continue;
        }

        // A pill is swallowed whole; anything you drink from gives a mouthful.
        let whole = matches!(container.kind, ContainerKind::Pill | ContainerKind::Patch);
        let amount = if whole {
            container.solution.total_volume()
        } else {
            SIP
        };
        let (mut dose, _) = container.mutate(&db, |solution| solution.split(amount));
        if dose.total_volume().is_zero() {
            continue;
        }

        let snapshot = dose.clone();
        let route = if container.kind == ContainerKind::Patch {
            Route::Patched
        } else {
            Route::Ingested
        };
        let assessment = assess_exposure(&snapshot, route, &body, &blood, &db);
        blood.0.receive(&mut dose, route, &mut body.0, &db);
        exposures.write(ChemicalExposure {
            actor: Some(player),
            target: player,
            route,
            source: ExposureSource::Direct,
            solution: snapshot,
            authorized: true,
            helpful: assessment.helpful,
            harmful: assessment.harmful,
            illicit: assessment.illicit,
            overdose: assessment.overdose,
        });
        if let Ok(transform) = transforms.get(player) {
            emit_world_sfx(
                &mut sounds,
                if matches!(route, Route::Patched) {
                    Sfx::PatchApply
                } else {
                    Sfx::Drink
                },
                transform.translation,
            );
        }

        // An empty pill is a wrapper. Nothing else despawns on use, because a
        // beaker you have drained is still a beaker.
        if whole {
            commands.entity(entity).despawn();
        }
    }
}

/// Runs the metabolism tick for every body in the lab.
pub(crate) fn run_metabolism(
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut clock: ResMut<MetabolismClock>,
    mut bodies: Query<(Entity, &mut Body, &mut Bloodstream)>,
    mut observations: Option<ResMut<crate::security::DrugObservations>>,
) {
    let Some(db) = db else {
        return;
    };
    let ticks = clock
        .0
        .tick(time.delta())
        .times_finished_this_tick()
        .min(MAX_CATCHUP_TICKS);
    if ticks == 0 {
        return;
    }

    for (entity, mut body, mut blood) in &mut bodies {
        // An untouched chemist with no damage has nothing a tick could change,
        // and mutating through the `Mut` guard would flag the component as
        // changed and wake the HUD and replication for nothing.
        if blood.0.is_empty() && !body.0.is_hurt() {
            continue;
        }
        for _ in 0..ticks {
            let report = metabolise(&mut body.0, &mut blood.0, &db);
            if let Some(observations) = observations.as_deref_mut() {
                observations.record_symptoms(
                    entity,
                    &blood.0,
                    report.applied_statuses,
                    &db,
                    time.elapsed_secs(),
                );
            }
        }
    }
}

/// Deliver every route through one transient, compartment-aware effect outbox.
pub(crate) fn forward_body_reactions(
    mut bodies: Query<(Entity, &Transform, &mut Bloodstream)>,
    mut reports: MessageWriter<ReactionsFired>,
    mut exposures: MessageReader<ChemicalExposure>,
    mut owners: Local<std::collections::HashMap<Entity, Option<Entity>>>,
) {
    owners.retain(|entity, _| bodies.contains(*entity));
    for exposure in exposures.read() {
        owners
            .entry(exposure.target)
            .and_modify(|owner| {
                if *owner != exposure.actor {
                    *owner = None;
                }
            })
            .or_insert(exposure.actor);
    }
    for (entity, transform, mut blood) in &mut bodies {
        // The outbox is transient; draining it must not wake network replication.
        for (compartment, report) in blood.bypass_change_detection().0.drain_reactions() {
            if let Some(mut message) = ReactionsFired::from_report(entity, &report) {
                message.source = Some(crate::hazards::ReactionOrigin {
                    kind: match compartment {
                        chem_sim::body::BodyCompartment::Stomach => {
                            crate::hazards::ReactionSource::Stomach
                        }
                        chem_sim::body::BodyCompartment::Blood => {
                            crate::hazards::ReactionSource::Blood
                        }
                    },
                    position: transform.translation,
                    // A patient's location never implies responsibility for dosing them.
                    owner: owners.get(&entity).copied().flatten(),
                });
                reports.write(message);
            }
        }
        if blood.0.blood.is_empty() && blood.0.stomach.is_empty() {
            owners.remove(&entity);
        }
    }
}

/// Authority-owned seconds until recovery, including the initial fade.
/// Replicated so each peer displays its own chemist's actual countdown.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MedbayRetrieval(pub f32);

/// Whatever `holder` is carrying lands on the floor just ahead of them.
/// Shared by passing out and by slipping.
pub(crate) fn drop_held_items(
    commands: &mut Commands,
    holder: Entity,
    transform: &Transform,
    held: &Query<(Entity, &HeldBy)>,
) {
    for (container, held_by) in held {
        if held_by.0 != holder {
            continue;
        }
        let ahead = transform.translation + transform.forward() * 0.4;
        commands
            .entity(container)
            .remove::<HeldBy>()
            .remove::<InventorySlot>()
            .insert(Transform::from_xyz(ahead.x, 0.08, ahead.z));
    }
}

/// Going down, from a slip, a blast or a jolt of current, means letting go of
/// whatever you were holding. Once per fall.
pub(crate) fn drop_items_when_knocked_down(
    mut commands: Commands,
    bodies: Query<(Entity, &Transform, &Bloodstream), Changed<Bloodstream>>,
    held: Query<(Entity, &HeldBy)>,
    mut down: Local<std::collections::HashSet<Entity>>,
) {
    for (entity, transform, blood) in &bodies {
        if !blood.0.knocked_down() {
            down.remove(&entity);
        } else if down.insert(entity) {
            drop_held_items(&mut commands, entity, transform, &held);
        }
    }
}

/// Edge marker for status-driven incapacity. Unlike damage collapse this does
/// not summon Medical or penalize the shift; it exists so the server performs
/// the one-time drop/claim release when sedation crosses its threshold.
#[derive(Component)]
pub struct ChemicallyIncapacitated;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_chemical_incapacitation(
    mut commands: Commands,
    chemists: Query<
        (
            Entity,
            &Body,
            &Bloodstream,
            &Transform,
            Has<ChemicallyIncapacitated>,
        ),
        (With<Chemist>, Changed<Bloodstream>),
    >,
    mut modes: Query<&mut crate::interaction::InteractionMode>,
    mut machines: Query<&mut crate::machines::Machine>,
    held: Query<(Entity, &HeldBy)>,
) {
    for (player, body, blood, transform, was_incapacitated) in &chemists {
        let incapacitated = blood.0.incapacitated();
        if incapacitated == was_incapacitated {
            continue;
        }
        if !incapacitated {
            commands.entity(player).remove::<ChemicallyIncapacitated>();
            continue;
        }

        commands.entity(player).insert(ChemicallyIncapacitated);
        // Damage collapse owns the identical cleanup on its own edge. Avoid
        // giving two deferred command paths responsibility for the same hand.
        if body.0.collapsed {
            continue;
        }
        drop_held_items(&mut commands, player, transform, &held);
        if let Ok(mut mode) = modes.get_mut(player) {
            crate::interaction::release_claim(player, &mut mode, &mut machines);
        }
    }
}

/// Everything that happens the moment a chemist goes down.
///
/// Takes the panel off the screen of a chemist who has just gone down.
///
/// The server released their claim in [`handle_collapse`]; this is the other
/// half, and it has to be local because `InteractionMode` is. Runs everywhere
/// rather than under authority, so a collapsed client is not left reading the
/// machine panel from the floor.
fn close_panel_on_collapse(
    mut players: Query<
        (
            &Body,
            &Bloodstream,
            &mut crate::interaction::InteractionMode,
        ),
        With<crate::player::LocalPlayer>,
    >,
) {
    for (body, blood, mut mode) in &mut players {
        if (body.0.collapsed || blood.0.incapacitated()) && !mode.is_roaming() {
            *mode = crate::interaction::InteractionMode::Roaming;
        }
    }
}

/// Split from the metabolism tick because a body can also collapse from a
/// blast, and both paths must let go of the machine and the beaker. Keyed off
/// `Added` rather than the tick report so there is exactly one place that
/// notices, whatever caused it.
///
/// `With<Chemist>` since M12, when crew gained `Body` too — a collapsed crew
/// member is not holding a machine claim or waiting on medical, they are
/// walking a route. See `crew::handle_crew_collapse` for their side of this.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_collapse(
    mut commands: Commands,
    session: Option<Res<crate::session::SessionKind>>,
    mut shift: ResMut<crate::orders::Shift>,
    mut radio: ResMut<crate::radio::RadioLog>,
    bodies: Query<(Entity, &Body), (Changed<Body>, With<Chemist>)>,
    down: Query<(), With<MedbayRetrieval>>,
    mut modes: Query<&mut crate::interaction::InteractionMode>,
    mut machines: Query<&mut crate::machines::Machine>,
    held: Query<(Entity, &HeldBy)>,
    transforms: Query<&Transform>,
) {
    for (player, body) in &bodies {
        if !body.0.collapsed || down.contains(player) {
            continue;
        }

        // Let go of whatever they were holding, where they stand.
        if let Ok(transform) = transforms.get(player) {
            for (container, holder) in &held {
                if holder.0 != player {
                    continue;
                }
                let ahead = transform.translation + transform.forward() * 0.4;
                commands
                    .entity(container)
                    .remove::<HeldBy>()
                    .remove::<InventorySlot>()
                    .insert(Transform::from_xyz(ahead.x, 0.08, ahead.z));
            }
        }

        // And of whatever machine they had open, or it stays claimed forever
        // and the other chemist can never use it.
        if let Ok(mut mode) = modes.get_mut(player) {
            crate::interaction::release_claim(player, &mut mode, &mut machines);
        }

        commands
            .entity(player)
            .insert(MedbayRetrieval(MEDBAY_FADE_SECONDS + MEDBAY_SECONDS));
        if session.as_deref() == Some(&crate::session::SessionKind::Training) {
            continue;
        }
        shift.adjust(crate::orders::Department::Medical, COLLAPSE_PENALTY);
        radio.push(
            crate::radio::RadioEntry::new(
                crate::radio::RadioChannel::Medical,
                "Chemistry, we're reading a crew member down in your lab. Someone is on the way.",
            )
            .speaker("Nurse Okonkwo")
            .negative()
            .urgent(),
        );
    }
}

/// Medical patches you up and returns you to its recovery room.
fn run_medbay_retrieval(
    mut commands: Commands,
    time: Res<Time>,
    mut radio: ResMut<crate::radio::RadioLog>,
    mut down: Query<(
        Entity,
        &mut MedbayRetrieval,
        &mut Body,
        &mut Bloodstream,
        &mut Transform,
    )>,
) {
    for (player, mut retrieval, mut body, mut blood, mut transform) in &mut down {
        // Somebody got to them first — the co-op save.
        if !body.0.collapsed {
            commands.entity(player).remove::<MedbayRetrieval>();
            continue;
        }

        // Collapse was detected this frame: its fade starts now, so do not
        // charge it for time that elapsed before the collapse was observed.
        if retrieval.is_added() {
            continue;
        }
        retrieval.0 -= time.delta_secs();
        if retrieval.0 > 0.0 {
            continue;
        }

        // Patched up, not healed: enough to stand, not enough to be careless.
        // The bloodstream is flushed, because whatever put them down is still
        // in there and would put them straight back down.
        body.0 = chem_sim::Vitals {
            damage: chem_sim::Damage {
                brute: PATCHED_UP.min(body.0.damage.brute),
                burn: PATCHED_UP.min(body.0.damage.burn),
                toxin: PATCHED_UP.min(body.0.damage.toxin),
                oxygen: Units::ZERO,
            },
            collapsed: false,
        };
        // Scale the whole body back under the recovery line in one step rather
        // than clamping each type, which for four maxed types would still leave
        // them collapsed.
        while body.0.total() >= chem_sim::RECOVER {
            for kind in DamageKind::ALL {
                let slot = body.0.damage.get_mut(kind);
                *slot = (*slot - Units::whole(5)).clamp_non_negative();
            }
        }
        *blood = Bloodstream::default();

        // Teleport while the local presentation is fully black.
        transform.translation = crate::lab::MEDBAY_DROP.with_y(crate::player::EYE_HEIGHT);
        commands.entity(player).remove::<MedbayRetrieval>();
        radio.push(
            crate::radio::RadioEntry::new(
                crate::radio::RadioChannel::Medical,
                "Got them back on their feet. Try not to make a habit of it.",
            )
            .speaker("Nurse Okonkwo"),
        );
    }
}

#[cfg(test)]
mod tests {
    //! Headless: message in, body out. No window, no renderer.
    //!
    //! The arithmetic of metabolism is covered in `crates/chem_sim/tests/body.rs`
    //! with no `App` at all. What is left to test here is the wiring — the
    //! clock, the keypress path, and who is allowed to act.

    use super::*;
    use crate::containers::HeldBy;
    use bevy::app::App;
    use chem_sim::{ChemData, DamageKind, Solution};
    use std::time::Duration;

    fn test_app() -> App {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should load");

        let mut app = App::new();
        app.insert_resource(ChemDb(data))
            .init_resource::<MetabolismClock>()
            .init_resource::<Time>()
            .add_message::<FromClient<ConsumeRequested>>()
            .add_message::<FromClient<ApplyHeldRequested>>()
            .add_message::<ChemicalExposure>()
            .add_message::<EmitWorldSfx>()
            .add_message::<ReactionsFired>()
            .add_systems(
                Update,
                (
                    handle_apply_held,
                    crate::spray::advance,
                    handle_consume,
                    run_metabolism,
                )
                    .chain(),
            );
        app
    }

    #[test]
    fn rebindable_apply_action_routes_to_the_active_hand() {
        let mut app = App::new();
        app.init_resource::<crate::local_input::LocalInputFrame>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<crate::settings::Settings>()
            .add_message::<ApplyHeldRequested>()
            .add_systems(Update, request_apply_held);
        let target = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((
            crate::player::LocalPlayer,
            crate::interaction::Focus {
                target: Some(target),
                point: Some(Vec3::new(1.0, 2.0, 3.0)),
            },
            crate::interaction::InteractionMode::Roaming,
            crate::containers::ActiveHand(Hand::Left),
        ));
        app.world_mut()
            .resource_mut::<crate::local_input::LocalInputFrame>()
            .press_for_test(crate::local_input::Action::Apply);

        app.update();

        let messages = app.world().resource::<Messages<ApplyHeldRequested>>();
        let mut cursor = messages.get_cursor();
        let requests = cursor.read(messages).collect::<Vec<_>>();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].hand, Hand::Left);
        assert_eq!(requests[0].target, Some(target));
        assert_eq!(requests[0].point, Some(Vec3::new(1.0, 2.0, 3.0)));
    }

    #[test]
    fn applying_with_no_focus_still_sends_the_camera_aim() {
        let mut app = App::new();
        app.init_resource::<crate::local_input::LocalInputFrame>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<crate::settings::Settings>()
            .add_message::<ApplyHeldRequested>()
            .add_systems(Update, request_apply_held);
        let player = app
            .world_mut()
            .spawn((
                crate::player::LocalPlayer,
                crate::interaction::Focus::default(),
                crate::interaction::InteractionMode::Roaming,
                crate::containers::ActiveHand(Hand::Left),
            ))
            .id();
        let view = Transform::from_rotation(Quat::from_rotation_x(0.7));
        app.world_mut().spawn((
            crate::player::PlayerCamera { chemist: player },
            GlobalTransform::from(view),
        ));
        app.world_mut()
            .resource_mut::<crate::local_input::LocalInputFrame>()
            .press_for_test(crate::local_input::Action::Apply);
        app.update();
        let requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ApplyHeldRequested>>()
            .drain()
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, None);
        assert_eq!(requests[0].point, None);
        assert!(requests[0].aim.unwrap().distance(*view.forward()) < 0.000001);
        assert_eq!(requests[0].hand, Hand::Left);
        assert!(requests[0].spray_payload.is_none());
    }

    /// A chemist holding `kind` filled with `amount` of `reagent`.
    fn chemist_holding(
        app: &mut App,
        kind: ContainerKind,
        reagent: &str,
        amount: i32,
    ) -> (Entity, Entity) {
        let id = app.world().resource::<ChemDb>().reagent(reagent);
        let player = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(0.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();

        let mut container = Container::new(kind);
        let _ = container.solution.add(id, Units::whole(amount));
        // `HeldBy` alone is not enough any more: the slot is what says *which*
        // hand, and every verb resolves the hand its request named.
        let held = app
            .world_mut()
            .spawn((
                container,
                HeldBy(player),
                InventorySlot {
                    owner: player,
                    slot: crate::containers::CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();
        (player, held)
    }

    fn consume(app: &mut App) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ConsumeRequested { hand: Hand::Right },
        });
        app.update();
    }

    /// Moves the clock on without running any real time.
    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    /// Puts a dose straight into the blood, skipping the container and the
    /// keypress. `Vitals` is `Copy`, so it can be taken out, handed to
    /// `receive` alongside the borrowed bloodstream, and written back.
    fn inject(app: &mut App, player: Entity, reagent: &str, amount: i32) {
        let db = app.world().resource::<ChemDb>().0.clone();
        let mut dose = Solution::unbounded();
        let _ = dose.add(db.reagent(reagent), Units::whole(amount));

        let mut entity = app.world_mut().entity_mut(player);
        let mut vitals = entity.get::<Body>().unwrap().0;
        entity.get_mut::<Bloodstream>().unwrap().0.receive(
            &mut dose,
            Route::Injected,
            &mut vitals,
            &db,
        );
        entity.get_mut::<Body>().unwrap().0 = vitals;
    }

    fn blood_of(app: &App, player: Entity) -> &chem_sim::Bloodstream {
        &app.world().get::<Bloodstream>(player).unwrap().0
    }

    #[test]
    fn drinking_takes_a_mouthful_out_of_the_beaker_and_into_the_stomach() {
        let mut app = test_app();
        let (player, beaker) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");

        consume(&mut app);

        let left = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(
            left.solution.volume_of(dylovene),
            Units::whole(35),
            "a sip, not the lot"
        );
        // 60% of a 5u sip lands, and it lands in the stomach rather than the
        // blood — that delay is the whole difference from a syringe.
        assert_eq!(
            blood_of(&app, player).stomach.volume_of(dylovene),
            Units::whole(3)
        );
        assert!(blood_of(&app, player).blood.is_empty());
    }

    #[test]
    fn a_pill_is_swallowed_whole_and_the_wrapper_goes_with_it() {
        let mut app = test_app();
        let (player, pill) = chemist_holding(&mut app, ContainerKind::Pill, "dylovene", 20);
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");

        consume(&mut app);

        assert!(
            app.world().get_entity(pill).is_err(),
            "an emptied pill is a wrapper, not glassware"
        );
        assert_eq!(
            blood_of(&app, player).stomach.volume_of(dylovene),
            Units::whole(12),
            "all 20u swallowed, 60% of it absorbed"
        );
    }

    #[test]
    fn drinking_an_empty_beaker_does_nothing() {
        let mut app = test_app();
        let (player, beaker) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);

        consume(&mut app);

        assert!(app.world().get_entity(beaker).is_ok());
        assert!(blood_of(&app, player).is_empty());
    }

    #[test]
    fn a_collapsed_chemist_cannot_drink() {
        let mut app = test_app();
        let (player, beaker) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true;

        consume(&mut app);

        let left = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(
            left.solution.total_volume(),
            Units::whole(40),
            "someone on the floor cannot reach their own beaker"
        );
    }

    #[test]
    fn the_clock_ticks_once_every_two_seconds() {
        let mut app = test_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        // Plasma does 3 toxin per tick, which makes the clock readable.
        inject(&mut app, player, "plasma", 10);

        advance(&mut app, 1.0);
        assert_eq!(
            app.world().get::<Body>(player).unwrap().0.damage.toxin,
            Units::ZERO,
            "one second is not a tick"
        );

        advance(&mut app, 1.0);
        assert_eq!(
            app.world().get::<Body>(player).unwrap().0.damage.toxin,
            Units::whole(3),
            "two seconds is"
        );
    }

    #[test]
    fn a_stalled_frame_cannot_deliver_a_whole_shifts_worth_of_poison() {
        let mut app = test_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        inject(&mut app, player, "plasma", 50);

        // One 20-second frame — an asset load, a window drag, a client joining.
        advance(&mut app, 20.0);

        assert_eq!(
            app.world().get::<Body>(player).unwrap().0.damage.toxin,
            Units::whole(9),
            "clamped to {MAX_CATCHUP_TICKS} ticks, not the ten the clock is owed"
        );
    }

    // -----------------------------------------------------------------------
    // Syringe
    // -----------------------------------------------------------------------

    fn apply(app: &mut App, target: Option<Entity>) {
        // Gameplay entities always have transforms. Most body fixtures do not
        // care where their patient is, so place an otherwise positionless one
        // within hand reach here; forged-distance tests send their request
        // directly and retain the position they are exercising.
        if let Some(target) = target {
            if app.world().get::<Transform>(target).is_none() {
                app.world_mut()
                    .entity_mut(target)
                    .insert(Transform::default());
            }
        }
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target,
                point: None,
            },
        });
        app.update();
        crate::spray::finish_flights(app);
    }

    /// A loose beaker on the bench holding `contents`.
    fn bench_beaker(app: &mut App, contents: &[(&str, i32)]) -> Entity {
        let db = app.world().resource::<ChemDb>().0.clone();
        let mut container = Container::new(ContainerKind::Beaker);
        for (key, amount) in contents {
            // `add` returns what did not fit. Ignoring it makes a fixture that
            // overflows its beaker look like it worked, and then the test that
            // reads it fails somewhere far less obvious.
            let overflow = container
                .solution
                .add(db.reagent(key), Units::whole(*amount));
            assert!(overflow.is_zero(), "{key} overflowed the test beaker");
        }
        app.world_mut()
            .spawn((container, Transform::from_xyz(1.0, 1.0, 0.0)))
            .id()
    }

    fn contents_of(app: &App, container: Entity) -> Solution {
        app.world()
            .get::<Container>(container)
            .unwrap()
            .solution
            .clone()
    }

    #[test]
    fn committed_injection_contains_the_actual_syringe_patient_and_dose() {
        use crate::interaction::observations::ActionCommitted;
        let mut app = test_app();
        app.add_message::<ActionCommitted>();
        let (player, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "kelotane", 5);
        let patient = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(1.0, 1.0, 0.0),
            ))
            .id();
        apply(&mut app, Some(patient));
        let event = app
            .world_mut()
            .resource_mut::<Messages<ActionCommitted>>()
            .drain()
            .next()
            .unwrap();
        assert!(
            matches!(event,ActionCommitted::Applied {actor,item,target,solution} if actor == player && item == syringe && target == patient && solution.total_volume() == Units::whole(5))
        );
    }

    #[test]
    fn a_syringe_draws_up_to_its_capacity_and_no_further() {
        let mut app = test_app();
        let (_, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "water", 0);
        let beaker = bench_beaker(&mut app, &[("dylovene", 40)]);
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");

        apply(&mut app, Some(beaker));

        assert_eq!(
            contents_of(&app, syringe).volume_of(dylovene),
            Units::whole(15),
            "a syringe holds 15u"
        );
        assert_eq!(
            contents_of(&app, beaker).volume_of(dylovene),
            Units::whole(25),
            "and the rest stays in the beaker"
        );
        let sounds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].sound, Sfx::SyringeDraw);
        apply(&mut app, Some(beaker));
        assert!(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .next()
                .is_none(),
            "a full syringe cannot draw or make a draw sound"
        );
    }

    #[test]
    fn drawing_takes_a_proportional_sample_of_a_mixture() {
        let mut app = test_app();
        let (_, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "water", 0);
        // Two reagents that do not react with each other, 2:1, inside a
        // beaker's 50u.
        let beaker = bench_beaker(&mut app, &[("sugar", 30), ("iron", 15)]);

        apply(&mut app, Some(beaker));

        let drawn = contents_of(&app, syringe);
        let sugar = app.world().resource::<ChemDb>().reagent("sugar");
        let iron = app.world().resource::<ChemDb>().reagent("iron");
        assert_eq!(drawn.volume_of(sugar), Units::whole(10));
        assert_eq!(drawn.volume_of(iron), Units::whole(5));
    }

    #[test]
    fn drawing_from_an_empty_beaker_leaves_the_syringe_empty() {
        let mut app = test_app();
        let (_, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "water", 0);
        let beaker = bench_beaker(&mut app, &[]);

        apply(&mut app, Some(beaker));

        assert!(contents_of(&app, syringe).is_empty());
        assert!(app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none());
    }

    #[test]
    fn applying_a_patch_uses_bandage_audio_and_only_after_receiving_a_dose() {
        let mut app = test_app();
        let (player, patch) = chemist_holding(&mut app, ContainerKind::Patch, "kelotane", 5);
        consume(&mut app);
        assert!(app.world().get_entity(patch).is_err());
        assert!(!blood_of(&app, player).blood.is_empty());
        let sounds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].sound, Sfx::PatchApply);
        consume(&mut app);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none());
    }

    #[test]
    fn injecting_empties_the_syringe_straight_into_the_blood() {
        let mut app = test_app();
        let (player, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "dylovene", 15);
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");

        apply(&mut app, None);

        assert!(
            contents_of(&app, syringe).is_empty(),
            "the syringe is spent"
        );
        // Injection bypasses the stomach entirely: all 15u, immediately, which
        // is exactly what drinking does not do.
        assert_eq!(
            blood_of(&app, player).blood.volume_of(dylovene),
            Units::whole(15)
        );
        assert!(blood_of(&app, player).stomach.is_empty());
    }

    /// The bug this whole two-hand pass had to be deliberate about.
    ///
    /// When a chemist holds something in each hand, resolving "what are they
    /// holding" with a `.find()` returns whichever item the ECS happens to
    /// iterate first — which still compiles, and fails non-deterministically.
    /// A request naming a hand must act on *that* hand's item.
    #[test]
    fn a_verb_acts_on_the_hand_the_request_named_not_an_arbitrary_one() {
        for hand in [Hand::Left, Hand::Right] {
            let mut app = test_app();
            // A syringe in the named hand, an empty beaker in the other.
            let (player, syringe) =
                chemist_holding(&mut app, ContainerKind::Syringe, "dylovene", 15);
            app.world_mut().entity_mut(syringe).insert(InventorySlot {
                owner: player,
                slot: crate::containers::CarrySlot::Hand(hand),
            });
            let other = match hand {
                Hand::Left => Hand::Right,
                Hand::Right => Hand::Left,
            };
            let beaker = app
                .world_mut()
                .spawn((
                    Container::new(ContainerKind::Beaker),
                    HeldBy(player),
                    InventorySlot {
                        owner: player,
                        slot: crate::containers::CarrySlot::Hand(other),
                    },
                ))
                .id();

            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ApplyHeldRequested {
                    aim: None,
                    spray_payload: None,
                    hand,
                    target: None,
                    point: None,
                },
            });
            app.update();

            let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
            assert!(
                contents_of(&app, syringe).is_empty(),
                "{hand:?}: the syringe in the named hand is the one that fired"
            );
            assert_eq!(
                blood_of(&app, player).blood.volume_of(dylovene),
                Units::whole(15),
                "{hand:?}: the full dose went in"
            );
            assert!(
                contents_of(&app, beaker).is_empty(),
                "{hand:?}: the other hand was untouched"
            );
        }
    }

    /// Nothing in the named hand means nothing happens, even when the other
    /// hand is holding something perfectly usable.
    #[test]
    fn a_verb_aimed_at_an_empty_hand_does_nothing() {
        let mut app = test_app();
        let (player, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "dylovene", 15);

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Left,
                target: None,
                point: None,
            },
        });
        app.update();

        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        assert_eq!(
            contents_of(&app, syringe).volume_of(dylovene),
            Units::whole(15),
            "the syringe in the right hand was not fired by a left-hand click"
        );
        assert!(blood_of(&app, player).blood.is_empty());
    }

    #[test]
    fn injecting_beats_drinking_to_the_same_dose() {
        let dose_in_blood = |kind: ContainerKind| {
            let mut app = test_app();
            let (player, _) = chemist_holding(&mut app, kind, "dylovene", 15);
            match kind {
                ContainerKind::Syringe => apply(&mut app, None),
                _ => consume(&mut app),
            }
            let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
            blood_of(&app, player).blood.volume_of(dylovene)
        };

        assert!(
            dose_in_blood(ContainerKind::Syringe) > dose_in_blood(ContainerKind::Beaker),
            "the needle is the whole reason to make one"
        );
    }

    #[test]
    fn a_smoke_projector_releases_its_full_profile_and_stays_refillable() {
        let mut app = test_app();
        let (player, projector) =
            chemist_holding(&mut app, ContainerKind::SmokeProjector, "dylovene", 30);

        consume(&mut app);

        assert!(contents_of(&app, projector).is_empty());
        assert!(
            app.world().get_entity(projector).is_ok(),
            "the projector is a reusable tool, not disposable packaging"
        );
        let mut clouds = app
            .world_mut()
            .query::<(&crate::hazards::SmokePayload, &crate::hazards::SmokeOwner)>();
        let (payload, owner) = clouds.single(app.world()).unwrap();
        assert_eq!(payload.0.total_volume(), Units::whole(30));
        assert_eq!(owner.0, Some(player));
    }

    #[test]
    fn a_spray_uses_a_small_aimed_dose_and_the_sprayed_route() {
        let mut app = test_app();
        let (actor, sprayer) =
            chemist_holding(&mut app, ContainerKind::SprayBottle, "dylovene", 30);
        let patient = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(1.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();

        apply(&mut app, Some(patient));

        assert_eq!(contents_of(&app, sprayer).total_volume(), Units::whole(27));
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, Some(actor));
        assert_eq!(records[0].route, Route::Sprayed);
    }

    #[test]
    fn a_syringe_can_be_used_on_the_other_chemist() {
        let mut app = test_app();
        let (_, _) = chemist_holding(&mut app, ContainerKind::Syringe, "dylovene", 15);
        // A second chemist, face down.
        let patient = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Client(Entity::PLACEHOLDER),
                },
                Body::default(),
                Bloodstream::default(),
            ))
            .id();

        apply(&mut app, Some(patient));

        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        assert_eq!(
            blood_of(&app, patient).blood.volume_of(dylovene),
            Units::whole(15),
            "reviving the other chemist is the best reason to have one in the room"
        );
    }

    #[test]
    fn a_syringe_can_be_used_on_the_character_lab_subject() {
        let mut app = test_app();
        let (actor, syringe) = chemist_holding(&mut app, ContainerKind::Syringe, "hyperzine", 5);
        let patient = app
            .world_mut()
            .spawn((
                crate::character_lab::TestSubject,
                Body::default(),
                Bloodstream::default(),
            ))
            .id();

        apply(&mut app, Some(patient));

        let hyperzine = app.world().resource::<ChemDb>().reagent("hyperzine");
        assert!(contents_of(&app, syringe).is_empty());
        assert_eq!(
            blood_of(&app, patient).blood.volume_of(hyperzine),
            Units::whole(5),
            "the mannequin uses the ordinary injection and bloodstream path"
        );
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, Some(actor));
        assert_eq!(records[0].target, patient);
        assert_eq!(records[0].route, Route::Injected);
        assert!(
            records[0].authorized,
            "deliberate mannequin tests must not count as patient abuse"
        );
    }

    #[test]
    fn a_beaker_pours_ten_units_into_another_container() {
        let mut app = test_app();
        let (player, source) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        let beaker = bench_beaker(&mut app, &[("plasma", 20)]);

        apply(&mut app, Some(beaker));

        assert!(
            blood_of(&app, player).is_empty(),
            "container-to-container pouring does not dose the holder"
        );
        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(30));
        assert_eq!(contents_of(&app, beaker).total_volume(), Units::whole(30));
        let sounds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!(
            sounds[0],
            EmitWorldSfx::new(Sfx::DirectPour, Vec3::new(1.0, 1.0, 0.0))
        );
    }

    #[test]
    fn a_beaker_splashes_ten_units_through_the_touch_route() {
        let mut app = test_app();
        let (actor, source) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        let target = app
            .world_mut()
            .spawn((Body::default(), Bloodstream::default()))
            .id();

        apply(&mut app, Some(target));

        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(30));
        assert_eq!(
            blood_of(&app, target).blood.volume_of(dylovene),
            Units::from_f64(1.5),
            "touch absorbs fifteen percent of the ten-unit splash",
        );
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, Some(actor));
        assert_eq!(records[0].target, target);
        assert_eq!(records[0].route, Route::Touched);
        assert_eq!(records[0].source, ExposureSource::Direct);
    }

    #[test]
    fn a_clean_matching_active_order_is_authorized_even_when_the_drug_is_harsh() {
        let mut app = test_app();
        let (_, _) = chemist_holding(&mut app, ContainerKind::Beaker, "arithrazine", 10);
        let arithrazine = app.world().resource::<ChemDb>().reagent("arithrazine");
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                crate::orders::Order {
                    reagent: arithrazine,
                    specific: true,
                    minimum_purity: 0.0,
                    amount: Units::whole(10),
                    plea: String::new(),
                    patience: 30.0,
                    waited: 0.0,
                    remedy: None,
                },
            ))
            .id();

        apply(&mut app, Some(target));

        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        // Its brute cost is a side effect of a medicine under its limit:
        // treatment, not harm. See `chem_world::assess_exposure`.
        assert!(!records[0].harmful, "a medicine's side effect is not harm");
        assert!(records[0].authorized, "the patient explicitly requested it");
    }

    #[test]
    fn helpful_crisis_care_is_authorized_without_matching_the_exact_order() {
        let mut app = test_app();
        let (_, _) = chemist_holding(&mut app, ContainerKind::Beaker, "bicaridine", 10);
        let mut injured = Body::default();
        injured.0.damage.brute = Units::whole(12);
        let target = app
            .world_mut()
            .spawn((
                injured,
                Bloodstream::default(),
                crate::crisis::CrisisResponse {
                    responders: vec!["Medical".to_string()],
                },
            ))
            .id();

        apply(&mut app, Some(target));

        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        assert!(records[0].helpful);
        assert!(records[0].authorized);
    }

    #[test]
    fn pouring_without_an_entity_target_makes_a_puddle() {
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 25);
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: None,
                point: Some(Vec3::new(1.0, 0.0, 0.0)),
            },
        });

        app.update();

        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(15));
        let puddles = app
            .world_mut()
            .query::<(&crate::chem_world::ChemicalPuddle, &Transform)>()
            .iter(app.world())
            .count();
        assert_eq!(puddles, 1);
    }

    #[test]
    fn a_mop_clears_a_spill_freely_and_never_pours() {
        let mut app = test_app();
        let (_, mop) = chemist_holding(&mut app, ContainerKind::Mop, "water", 0);
        let db = app.world().resource::<ChemDb>();
        let oil = db.reagent("oil");
        let mut spilled = chem_sim::Solution::unbounded();
        let _ = spilled.add(oil, Units::whole(45));
        let spill = app
            .world_mut()
            .spawn((
                crate::chem_world::ChemicalPuddle::from_solution(spilled, None),
                Transform::from_xyz(1.0, 0.0, 0.0),
            ))
            .id();
        let swipe = || FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: None,
                point: Some(Vec3::new(1.1, 0.0, 0.0)),
            },
        };
        let left = |app: &App| {
            app.world()
                .get::<crate::chem_world::ChemicalPuddle>(spill)
                .unwrap()
                .solution
                .volume_of(oil)
        };

        app.world_mut().write_message(swipe());
        app.update();
        assert_eq!(left(&app), Units::whole(35));

        // No capacity: it keeps going until the floor is clean.
        for _ in 0..4 {
            app.world_mut().write_message(swipe());
            app.update();
        }
        assert_eq!(left(&app), Units::ZERO);
        assert!(contents_of(&app, mop).is_empty(), "the mop holds nothing");
        assert_eq!(
            app.world_mut()
                .query::<&crate::chem_world::ChemicalPuddle>()
                .iter(app.world())
                .count(),
            1,
            "a mop never leaves a spill of its own"
        );
    }

    #[test]
    fn a_player_mop_removes_the_same_burn_and_blob_residue_as_the_janitor() {
        use crate::utility_ai::janitor::{FloorResidue, ResidueKind};
        for kind in [ResidueKind::BurnMark, ResidueKind::BlobGoo] {
            let mut app = test_app();
            let (_, mop) = chemist_holding(&mut app, ContainerKind::Mop, "water", 0);
            let residue = app
                .world_mut()
                .spawn((
                    FloorResidue { kind, radius: 0.6 },
                    Transform::from_xyz(1.0, 0.018, 0.0),
                ))
                .id();
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ApplyHeldRequested {
                    aim: None,
                    spray_payload: None,
                    hand: Hand::Right,
                    target: None,
                    point: Some(Vec3::new(1.1, 0.0, 0.0)),
                },
            });
            app.update();
            assert!(app.world().get_entity(residue).is_err());
            assert!(contents_of(&app, mop).is_empty());
        }
    }

    #[test]
    fn a_forged_distant_splash_is_rejected_before_liquid_or_body_mutation() {
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(20.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(target),
                point: Some(Vec3::new(20.0, crate::player::EYE_HEIGHT, 0.0)),
            },
        });
        app.update();

        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(40));
        assert!(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .next()
                .is_none(),
            "a rejected remote splash must remain silent"
        );
        assert!(blood_of(&app, target).is_empty());
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert!(
            records.is_empty(),
            "a refused splash has no exposure record"
        );
    }

    #[test]
    fn forged_distant_and_non_finite_floor_pours_do_not_spill_or_consume() {
        for point in [
            Vec3::new(20.0, 0.0, 0.0),
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
        ] {
            let mut app = test_app();
            let (_, source) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 25);
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ApplyHeldRequested {
                    aim: None,
                    spray_payload: None,
                    hand: Hand::Right,
                    target: None,
                    point: Some(point),
                },
            });

            app.update();

            assert_eq!(
                contents_of(&app, source).total_volume(),
                Units::whole(25),
                "invalid point {point:?} consumed liquid"
            );
            let puddles = app
                .world_mut()
                .query::<&crate::chem_world::ChemicalPuddle>()
                .iter(app.world())
                .count();
            assert_eq!(puddles, 0, "invalid point {point:?} spawned a puddle");
        }
    }

    #[test]
    fn a_solid_wall_blocks_a_forged_splash_inside_the_distance_limit() {
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 40);
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(2.5, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();
        app.world_mut().spawn((
            Transform::from_xyz(1.25, crate::player::EYE_HEIGHT, 0.0),
            crate::lab::Solid {
                half_extents: Vec3::new(0.1, 1.0, 1.0),
            },
        ));

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(target),
                point: None,
            },
        });
        app.update();

        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(40));
        assert!(blood_of(&app, target).is_empty());
    }

    #[test]
    fn a_syringe_gun_injects_from_beyond_ordinary_reach_but_not_from_beyond_its_own() {
        let mut app = test_app();
        let (_, _) = chemist_holding(&mut app, ContainerKind::SyringeGun, "dylovene", 15);
        // 5m is well past the ordinary 2.6m hand reach, but inside a Syringe
        // Gun's own 6.0m.
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(5.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();

        apply(&mut app, Some(target));

        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        assert!(
            blood_of(&app, target)
                .blood
                .volume_of(dylovene)
                .is_positive(),
            "5m is within a Syringe Gun's own reach"
        );
    }

    #[test]
    fn a_syringe_gun_is_loaded_from_the_other_hand_and_the_spent_syringe_lands_pickable() {
        let mut app = test_app();
        let (player, gun) = chemist_holding(&mut app, ContainerKind::SyringeGun, "dylovene", 0);
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        let mut syringe = Container::new(ContainerKind::Syringe);
        let _ = syringe.solution.add(dylovene, Units::whole(10));
        let ammo = app
            .world_mut()
            .spawn((
                syringe,
                InventorySlot {
                    owner: player,
                    slot: crate::containers::CarrySlot::Hand(Hand::Left),
                },
            ))
            .id();
        consume(&mut app);
        assert!(
            app.world().get_entity(ammo).is_err(),
            "the syringe is spent"
        );
        assert_eq!(contents_of(&app, gun).total_volume(), Units::whole(10));

        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(4.0, crate::crew::BODY_OFFSET, 0.0),
            ))
            .id();
        apply(&mut app, Some(target));

        assert!(contents_of(&app, gun).is_empty());
        assert!(blood_of(&app, target)
            .blood
            .volume_of(dylovene)
            .is_positive());
        let landed = app
            .world_mut()
            .query::<(&Container, &Transform, Option<&InventorySlot>)>()
            .iter(app.world())
            .filter(|(c, _, slot)| c.kind == ContainerKind::Syringe && slot.is_none())
            .count();
        assert_eq!(landed, 1, "the dart comes down as a loose syringe");
    }

    #[test]
    fn chemical_jet_delivers_a_measured_surface_dose_at_range_without_dosing_a_bystander() {
        let mut app = test_app();
        app.add_message::<crate::stagecraft::ActionCue>();
        let (_, source) = chemist_holding(&mut app, ContainerKind::ChemicalJet, "dylovene", 5);
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(6.5, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();
        let bystander = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(6.4, crate::player::EYE_HEIGHT, 0.7),
            ))
            .id();
        apply(&mut app, Some(target));
        assert!(contents_of(&app, source).is_empty());
        assert!(!blood_of(&app, target).is_empty());
        assert!(blood_of(&app, bystander).is_empty());
        let exposures: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(exposures.len(), 1);
        assert_eq!(exposures[0].route, Route::Sprayed);
        assert_eq!(exposures[0].solution.total_volume(), Units::whole(5));
        apply(&mut app, Some(target));
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<crate::stagecraft::ActionCue>>()
                .drain()
                .count(),
            0,
            "an empty tool emits no spray animation"
        );
    }

    #[test]
    fn chemical_jet_spends_a_shot_but_cannot_dose_through_walls_or_beyond_its_falling_arc() {
        for (distance, blocked) in [(9.0, false), (6.0, true)] {
            let mut app = test_app();
            let (_, source) = chemist_holding(&mut app, ContainerKind::ChemicalJet, "dylovene", 20);
            let target = app
                .world_mut()
                .spawn((
                    Body::default(),
                    Bloodstream::default(),
                    Transform::from_xyz(distance, crate::player::EYE_HEIGHT, 0.0),
                ))
                .id();
            if blocked {
                app.world_mut().spawn((
                    Transform::from_xyz(3.0, crate::player::EYE_HEIGHT, 0.0),
                    crate::lab::Solid {
                        half_extents: Vec3::new(0.1, 3.0, 3.0),
                    },
                ));
            }
            apply(&mut app, Some(target));
            assert_eq!(contents_of(&app, source).total_volume(), Units::whole(15));
            assert!(blood_of(&app, target).is_empty());
        }
    }

    #[test]
    fn an_ordinary_syringe_still_cannot_reach_five_metres() {
        // Regression guard: widening the Syringe branch to include
        // SyringeGun must not widen an ordinary Syringe's own reach too.
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::Syringe, "dylovene", 15);
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(5.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();

        apply(&mut app, Some(target));

        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(15));
        assert!(blood_of(&app, target).is_empty());
    }

    #[test]
    fn a_pressure_sprayer_hits_every_body_caught_in_its_cone_but_not_one_outside_it() {
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::PressureSprayer, "dylovene", 30);
        // Two bodies a few centimetres apart, both dead ahead at 3m — well
        // inside the 20 degree half-angle.
        let in_cone_a = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(3.0, crate::player::EYE_HEIGHT, 0.15),
            ))
            .id();
        let in_cone_b = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(3.0, crate::player::EYE_HEIGHT, -0.15),
            ))
            .id();
        // Nearly perpendicular to the aim direction: outside the cone
        // entirely, regardless of allegiance — nothing about this fixture
        // marks it as an ally or a hostile, which is the point.
        let outside_cone = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(0.1, crate::player::EYE_HEIGHT, 3.0),
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: None,
                point: Some(Vec3::new(3.0, crate::player::EYE_HEIGHT, 0.0)),
            },
        });
        app.update();
        crate::spray::finish_flights(&mut app);

        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        assert!(blood_of(&app, in_cone_a)
            .blood
            .volume_of(dylovene)
            .is_positive());
        assert!(blood_of(&app, in_cone_b)
            .blood
            .volume_of(dylovene)
            .is_positive());
        assert!(
            blood_of(&app, outside_cone).is_empty(),
            "a body outside the cone's half-angle is untouched — a cone weapon has no ally/hostile filter, only geometry"
        );
        // The bodies share the fixed shot, rather than multiplying its chemical volume.
        assert_eq!(
            contents_of(&app, source).total_volume(),
            Units::whole(30 - 3)
        );
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 2, "one exposure per body actually caught");
    }

    #[test]
    fn a_cone_shares_its_last_dose_across_adjacent_bodies_without_duplicating_it() {
        let mut app = test_app();
        // Exactly one SPRAY_DOSE in the tank — only one of the two bodies can
        // possibly be dosed.
        let (_, source) = chemist_holding(&mut app, ContainerKind::PressureSprayer, "dylovene", 3);
        let a = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(3.0, crate::player::EYE_HEIGHT, 0.05),
            ))
            .id();
        let b = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(3.0, crate::player::EYE_HEIGHT, -0.05),
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: None,
                point: Some(Vec3::new(3.0, crate::player::EYE_HEIGHT, 0.0)),
            },
        });
        app.update();
        crate::spray::finish_flights(&mut app);

        assert_eq!(
            contents_of(&app, source).total_volume(),
            Units::ZERO,
            "the whole tank went to one shot"
        );
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(
            records.len(),
            2,
            "both adjacent bodies share one fixed shot"
        );
        let dylovene = app.world().resource::<ChemDb>().reagent("dylovene");
        let hit_total = blood_of(&app, a).blood.volume_of(dylovene)
            + blood_of(&app, b).blood.volume_of(dylovene);
        assert!(hit_total.is_positive(), "exactly one of the two got dosed");
    }

    #[test]
    fn a_solid_wall_blocks_a_cone_sprays_extended_reach_too() {
        // Extended reach must not shoot through walls. Mirrors
        // `a_solid_wall_blocks_a_forged_splash_inside_the_distance_limit`,
        // but at a distance only a cone-spray item's own reach would allow.
        let mut app = test_app();
        let (_, source) = chemist_holding(&mut app, ContainerKind::PressureSprayer, "dylovene", 30);
        let target = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(4.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();
        app.world_mut().spawn((
            Transform::from_xyz(2.0, crate::player::EYE_HEIGHT, 0.0),
            crate::lab::Solid {
                half_extents: Vec3::new(0.1, 1.0, 1.0),
            },
        ));

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(target),
                point: None,
            },
        });
        app.update();
        crate::spray::finish_flights(&mut app);

        assert_eq!(contents_of(&app, source).total_volume(), Units::whole(27));
        assert!(blood_of(&app, target).is_empty());
    }

    #[test]
    fn chemical_incapacitation_drops_the_hand_and_releases_the_panel() {
        let mut app = test_app();
        app.add_systems(Update, handle_chemical_incapacitation);
        let (player, beaker) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 10);
        let machine = app
            .world_mut()
            .spawn(crate::machines::Machine::new(
                crate::machines::MachineKind::MixingChamber,
            ))
            .id();
        app.world_mut().entity_mut(player).insert((
            Transform::default(),
            crate::interaction::InteractionMode::UsingMachine(machine),
        ));
        app.world_mut()
            .get_mut::<crate::machines::Machine>(machine)
            .unwrap()
            .in_use_by = Some(player);
        app.world_mut()
            .get_mut::<Bloodstream>(player)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Sedated, 20.0, 2.0);

        app.update();

        assert!(app.world().get::<ChemicallyIncapacitated>(player).is_some());
        assert!(app.world().get::<HeldBy>(beaker).is_none());
        assert_eq!(
            app.world()
                .get::<crate::machines::Machine>(machine)
                .unwrap()
                .in_use_by,
            None
        );
        assert_eq!(
            *app.world()
                .get::<crate::interaction::InteractionMode>(player)
                .unwrap(),
            crate::interaction::InteractionMode::Roaming
        );

        app.world_mut()
            .get_mut::<Bloodstream>(player)
            .unwrap()
            .0
            .counter_status(chem_sim::StatusKind::Sedated, 100.0, 100.0);
        app.update();
        assert!(app.world().get::<ChemicallyIncapacitated>(player).is_none());
    }

    // -----------------------------------------------------------------------
    // Collapse
    // -----------------------------------------------------------------------

    /// The collapse systems need the shift tally and the radio, which the
    /// leaner app above deliberately does without.
    fn collapse_app() -> App {
        let mut app = test_app();
        app.init_resource::<crate::orders::Shift>()
            .init_resource::<crate::radio::RadioLog>()
            .add_systems(Update, (handle_collapse, run_medbay_retrieval).chain());
        app
    }

    fn flatten(app: &mut App, player: Entity) {
        app.world_mut()
            .get_mut::<Body>(player)
            .unwrap()
            .0
            .apply(chem_sim::Damage::of(DamageKind::Brute, Units::whole(120)));
        app.update();
    }

    #[test]
    fn going_down_drops_what_you_were_holding() {
        let mut app = collapse_app();
        let (player, beaker) = chemist_holding(&mut app, ContainerKind::Beaker, "dylovene", 30);
        app.world_mut()
            .entity_mut(player)
            .insert(Transform::default());

        flatten(&mut app, player);

        assert!(
            app.world().get::<HeldBy>(beaker).is_none(),
            "an unconscious chemist is not still holding their beaker"
        );
    }

    #[test]
    fn going_down_releases_the_machine_you_had_open() {
        let mut app = collapse_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        let machine = app
            .world_mut()
            .spawn(crate::machines::Machine::new(
                crate::machines::MachineKind::ChemMaster5000,
            ))
            .id();
        app.world_mut().entity_mut(player).insert((
            Transform::default(),
            crate::interaction::InteractionMode::UsingMachine(machine),
        ));
        app.world_mut()
            .get_mut::<crate::machines::Machine>(machine)
            .unwrap()
            .in_use_by = Some(player);

        flatten(&mut app, player);

        assert_eq!(
            app.world()
                .get::<crate::machines::Machine>(machine)
                .unwrap()
                .in_use_by,
            None,
            "otherwise the machine stays claimed and the other chemist is locked out"
        );
        assert_eq!(
            *app.world()
                .get::<crate::interaction::InteractionMode>(player)
                .unwrap(),
            crate::interaction::InteractionMode::Roaming
        );
    }

    #[test]
    fn going_down_costs_standing_once() {
        let mut app = collapse_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        app.world_mut()
            .entity_mut(player)
            .insert(Transform::default());

        flatten(&mut app, player);
        let after = app
            .world()
            .resource::<crate::orders::Shift>()
            .standing(crate::orders::Department::Medical);
        assert_eq!(after, COLLAPSE_PENALTY);

        // Still down several frames later; it must not keep charging.
        app.update();
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::orders::Shift>()
                .standing(crate::orders::Department::Medical),
            after,
            "the penalty is for going down, not for staying down"
        );
    }

    #[test]
    fn medical_eventually_comes_and_gets_you() {
        // The anti-softlock: alone and unable to walk, drink or reach a
        // machine, a chemist would otherwise be stuck for the rest of the game.
        let mut app = collapse_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        app.world_mut()
            .entity_mut(player)
            .insert(Transform::default());
        inject(&mut app, player, "plasma", 40);

        flatten(&mut app, player);
        assert!(app.world().get::<Body>(player).unwrap().0.collapsed);

        for _ in 0..(((MEDBAY_FADE_SECONDS + MEDBAY_SECONDS) / 0.5).ceil() as u32 + 2) {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(0.5));
            app.update();
        }

        let body = app.world().get::<Body>(player).unwrap();
        assert!(!body.0.collapsed, "back on their feet");
        assert!(body.0.total() < chem_sim::RECOVER, "and staying that way");
        assert!(
            blood_of(&app, player).is_empty(),
            "flushed, or whatever put them down would do it again immediately"
        );
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            crate::lab::MEDBAY_DROP.with_y(crate::player::EYE_HEIGHT)
        );
    }

    #[test]
    fn medbay_waits_for_the_fade_then_five_full_seconds() {
        let mut app = collapse_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        let start = app.world().get::<Transform>(player).unwrap().translation;
        flatten(&mut app, player);
        advance(&mut app, MEDBAY_FADE_SECONDS);
        assert_eq!(app.world().get::<MedbayRetrieval>(player).unwrap().0, 5.0);
        advance(&mut app, 4.99);
        assert!(app.world().get::<Body>(player).unwrap().0.collapsed);
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            start
        );
        advance(&mut app, 0.02);
        assert!(!app.world().get::<Body>(player).unwrap().0.collapsed);
        assert!(app.world().get::<MedbayRetrieval>(player).is_none());
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            crate::lab::MEDBAY_DROP.with_y(crate::player::EYE_HEIGHT)
        );
    }

    #[test]
    fn a_syringe_beats_the_medbay_clock() {
        // The co-op case, and the best reason to have a second chemist.
        let mut app = collapse_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);
        app.world_mut()
            .entity_mut(player)
            .insert(Transform::default());

        flatten(&mut app, player);
        assert!(app.world().get::<MedbayRetrieval>(player).is_some());

        // Somebody gets to them first.
        app.world_mut()
            .get_mut::<Body>(player)
            .unwrap()
            .0
            .heal(chem_sim::Damage::of(DamageKind::Brute, Units::whole(60)));
        app.update();

        assert!(
            app.world().get::<MedbayRetrieval>(player).is_none(),
            "medical stand down once someone else has handled it"
        );
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            Vec3::ZERO
        );
    }

    #[test]
    fn an_unpoisoned_body_is_left_alone_entirely() {
        let mut app = test_app();
        let (player, _) = chemist_holding(&mut app, ContainerKind::Beaker, "water", 0);

        advance(&mut app, 10.0);

        assert!(
            !app.world().get::<Body>(player).unwrap().0.is_hurt(),
            "nothing to metabolise means nothing happens"
        );
        assert_eq!(
            app.world()
                .get::<Body>(player)
                .unwrap()
                .0
                .fraction(DamageKind::Toxin),
            0.0
        );
    }
}
