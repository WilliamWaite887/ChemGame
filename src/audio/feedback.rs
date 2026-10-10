//! Cues for committed state transitions, sampled after gameplay's Update.
use super::{EmitWorldSfx, PlaySfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::crew::CrewMember;
use crate::interaction::InteractionMode;
use crate::machines::{Machine, MachineKind, Thermostat};
use crate::player::{LocalPlayer, Player};
use crate::rogue_ai::{AiDevice, AiProgress, AttackPhase, Countermeasure, DeviceRole};
use bevy::prelude::*;
use std::collections::HashMap;

#[derive(Resource, Default)]
pub(super) struct FeedbackState {
    steps: HashMap<Entity, Step>,
    heaters: HashMap<Entity, bool>,
    ai: Option<AiSnapshot>,
}

struct AiSnapshot {
    campaign: Option<crate::arc::CampaignId>,
    isolated: bool,
    holder: Option<Entity>,
    counter: Countermeasure,
    fixtures: HashMap<String, FixtureSnapshot>,
}

#[derive(Clone, Copy)]
struct FixtureSnapshot {
    isolated: bool,
    attack: AttackPhase,
}

impl AiSnapshot {
    fn new(progress: &AiProgress) -> Self {
        Self {
            campaign: progress.campaign,
            isolated: progress.isolated,
            holder: progress.purge.holder,
            counter: progress.purge.counter,
            fixtures: progress
                .fixtures
                .iter()
                .map(|fixture| {
                    (
                        fixture.spot.clone(),
                        FixtureSnapshot {
                            isolated: fixture.isolated,
                            attack: fixture.attack,
                        },
                    )
                })
                .collect(),
        }
    }
}

pub(super) fn reset(mut state: ResMut<FeedbackState>) {
    *state = FeedbackState::default();
}

struct Step {
    position: Vec3,
    travelled: f32,
}

pub(super) fn play_footsteps(
    actors: Query<
        (Entity, &Transform, &Body, Option<&Bloodstream>, Has<Player>),
        Or<(With<Player>, With<CrewMember>)>,
    >,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<FeedbackState>,
    mut sounds: MessageWriter<EmitWorldSfx>,
) {
    state.steps.retain(|entity, _| actors.contains(*entity));
    for (entity, at, body, blood, player) in &actors {
        let position = at.translation;
        let step = state.steps.entry(entity).or_insert(Step {
            position,
            travelled: 0.0,
        });
        let delta = position - step.position;
        step.position = position;
        let distance = delta.xz().length();
        // A moved ragdoll, teleport or newly restored actor is not walking.
        if !position.is_finite()
            || !delta.is_finite()
            || distance > 4.0
            || delta.y.abs() > 1.5
            || body.0.collapsed
            || blood.is_some_and(|blood| blood.0.incapacitated() || blood.0.knocked_down())
        {
            step.travelled = 0.0;
            continue;
        }
        step.travelled += distance;
        if step.travelled < 0.9 {
            continue;
        }
        step.travelled %= 0.9;
        let foot = position
            - Vec3::Y
                * if player {
                    crate::player::EYE_HEIGHT
                } else {
                    crate::crew::BODY_OFFSET
                };
        let room = areas
            .as_deref()
            .and_then(|areas| areas.room_at(foot))
            .unwrap_or("")
            .to_ascii_lowercase();
        let metal = foot.y < -1.0
            || ["maintenance", "engineering", "tunnel"]
                .iter()
                .any(|name| room.contains(name));
        sounds.write(EmitWorldSfx {
            sound: if metal {
                Sfx::FootstepMetal
            } else {
                Sfx::FootstepFloor
            },
            position: foot,
        });
    }
}

pub(super) fn play_heater_transitions(
    machines: Query<(Entity, &Machine, &Thermostat, &Transform)>,
    mut state: ResMut<FeedbackState>,
    mut sounds: MessageWriter<EmitWorldSfx>,
) {
    state.heaters.retain(|entity, _| machines.contains(*entity));
    for (entity, machine, thermostat, at) in &machines {
        if machine.kind != MachineKind::ReactionChamber {
            continue;
        }
        if let Some(previous) = state.heaters.insert(entity, thermostat.powered) {
            if previous != thermostat.powered {
                sounds.write(EmitWorldSfx {
                    sound: if thermostat.powered {
                        Sfx::HeaterStart
                    } else {
                        Sfx::HeaterStop
                    },
                    position: at.translation,
                });
            }
        }
    }
}

fn panel_depth(mode: InteractionMode) -> u8 {
    // Machine claim transitions are handled separately from their overlays.
    match mode {
        InteractionMode::Roaming | InteractionMode::UsingMachine(_) => 0,
        InteractionMode::Social { return_to_book, .. } => 1 + u8::from(return_to_book),
        _ => 1,
    }
}

pub(super) fn play_panel_sfx(
    player: Query<&InteractionMode, With<LocalPlayer>>,
    wheel: Option<Res<crate::local_input::ActionWheelState>>,
    paused: Option<Res<crate::settings::Paused>>,
    radio: Option<Res<crate::ui::RadioLogOpen>>,
    mut previous: Local<Option<(InteractionMode, u8)>>,
    mut sounds: MessageWriter<PlaySfx>,
) {
    let mode = player.iter().next().copied().unwrap_or_default();
    let mode_depth = panel_depth(mode);
    let depth = mode_depth
        + u8::from(wheel.is_some_and(|wheel| wheel.open))
        + u8::from(paused.is_some_and(|paused| paused.0))
        + u8::from(radio.is_some_and(|radio| radio.0));
    if let Some((old_mode, old_depth)) = previous.replace((mode, depth)) {
        if mode == InteractionMode::AiConsole && old_mode != InteractionMode::AiConsole {
            sounds.write(PlaySfx(Sfx::TerminalOn));
        } else if old_mode == InteractionMode::AiConsole && mode != InteractionMode::AiConsole {
            sounds.write(PlaySfx(Sfx::TerminalOff));
        } else if mode.claimed_machine() != old_mode.claimed_machine() {
            // Book/inspection/social overlays keep their machine claim, so
            // returning to the same panel does not replay its opening cue.
            let cue = if mode.claimed_machine().is_some() {
                Sfx::UiOpen
            } else {
                Sfx::UiClose
            };
            sounds.write(PlaySfx(cue));
        } else if depth > old_depth || (depth == old_depth && mode != old_mode && mode_depth > 0) {
            sounds.write(PlaySfx(Sfx::UiOpen));
        } else if depth < old_depth {
            sounds.write(PlaySfx(Sfx::UiClose));
        }
    }
}

pub(super) fn play_ai_transitions(
    progress: Option<Res<AiProgress>>,
    devices: Query<(&AiDevice, &Transform)>,
    mut state: ResMut<FeedbackState>,
    mut sounds: MessageWriter<EmitWorldSfx>,
) {
    let Some(progress) = progress else {
        state.ai = None;
        return;
    };
    // Timers change every frame. Remember only to compare edges, never play
    // a warning merely because a save or a new campaign contains one.
    if state
        .ai
        .as_ref()
        .is_none_or(|old| old.campaign != progress.campaign)
    {
        state.ai = Some(AiSnapshot::new(&progress));
        return;
    }
    let previous = state.ai.as_mut().unwrap();
    let core = devices
        .iter()
        .find(|(device, _)| device.role == DeviceRole::Core)
        .map(|(_, at)| at.translation);
    if let Some(position) = core {
        if !previous.isolated && progress.isolated {
            sounds.write(EmitWorldSfx {
                sound: Sfx::AiPowerDown,
                position,
            });
        }
        if previous.holder != progress.purge.holder {
            let sound = if progress.purge.holder.is_some() {
                Sfx::LeverStart
            } else {
                Sfx::LeverStop
            };
            sounds.write(EmitWorldSfx { sound, position });
        }
        // Coolant amounts and timers are continuous. Only entering or clearing
        // an actual purge obstruction changes the console's audible status.
        if !progress.isolated
            && std::mem::discriminant(&previous.counter)
                != std::mem::discriminant(&progress.purge.counter)
        {
            let sound = match progress.purge.counter {
                Countermeasure::Thermal { .. } | Countermeasure::Shield => Sfx::TerminalError,
                Countermeasure::Choice => Sfx::TerminalPrompt,
                Countermeasure::None => Sfx::TerminalConfirm,
            };
            sounds.write(EmitWorldSfx { sound, position });
        }
    }
    previous.isolated = progress.isolated;
    previous.holder = progress.purge.holder;
    previous.counter = progress.purge.counter;
    previous.fixtures.retain(|spot, _| {
        progress
            .fixtures
            .iter()
            .any(|fixture| &fixture.spot == spot)
    });
    if progress.isolated {
        return;
    }
    for fixture in &progress.fixtures {
        let next = FixtureSnapshot {
            isolated: fixture.isolated,
            attack: fixture.attack,
        };
        let Some(old) = previous.fixtures.get_mut(&fixture.spot) else {
            previous.fixtures.insert(fixture.spot.clone(), next);
            continue;
        };
        let old = std::mem::replace(old, next);
        let Some((device, at)) = devices
            .iter()
            .find(|(device, _)| device.spot == fixture.spot)
        else {
            continue;
        };
        let position = at.translation;
        if !old.isolated && fixture.isolated {
            sounds.write(EmitWorldSfx {
                sound: Sfx::LeverStart,
                position,
            });
            sounds.write(EmitWorldSfx {
                sound: Sfx::AiPowerDown,
                position,
            });
            continue;
        }
        if !fixture.live() {
            continue;
        }
        if !matches!(old.attack, AttackPhase::Warning { .. })
            && matches!(fixture.attack, AttackPhase::Warning { .. })
        {
            let sound = match device.role {
                DeviceRole::Terminal => Sfx::AiCharge,
                DeviceRole::Vent | DeviceRole::AirHub => Sfx::AiHardwareStrain,
                _ => continue,
            };
            sounds.write(EmitWorldSfx { sound, position });
        } else if let AttackPhase::Warning { target, .. } = old.attack {
            if matches!(fixture.attack, AttackPhase::Recovery { .. }) {
                let (sound, position) = match device.role {
                    DeviceRole::Terminal => (Sfx::ElectricalArc, Vec3::from_array(target)),
                    DeviceRole::Vent | DeviceRole::AirHub => (Sfx::VentBlast, position),
                    _ => continue,
                };
                sounds.write(EmitWorldSfx { sound, position });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rogue_ai::RogueFixture;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<FeedbackState>()
            .add_message::<EmitWorldSfx>();
        app
    }

    fn take(app: &mut App) -> Vec<EmitWorldSfx> {
        app.world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect()
    }

    #[test]
    fn footsteps_follow_travel_without_teleport_idle_or_ragdoll_steps() {
        let mut app = app();
        app.add_systems(Update, play_footsteps);
        let actor = app
            .world_mut()
            .spawn((
                Player,
                Body::default(),
                Transform::from_xyz(0.0, crate::player::EYE_HEIGHT, 0.0),
            ))
            .id();
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .x = 1.0;
        app.update();
        let heard = take(&mut app);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].sound, Sfx::FootstepFloor);
        assert_eq!(heard[0].position, Vec3::X);
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation = Vec3::new(50.0, -2.0, 0.0);
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .x += 1.0;
        app.update();
        assert_eq!(take(&mut app)[0].sound, Sfx::FootstepMetal);
        app.world_mut().get_mut::<Body>(actor).unwrap().0.collapsed = true;
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .x += 1.0;
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut().get_mut::<Body>(actor).unwrap().0.collapsed = false;
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation = Vec3::NAN;
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation = Vec3::Y * crate::player::EYE_HEIGHT;
        app.update();
        assert!(take(&mut app).is_empty());
        app.update();
        assert!(
            take(&mut app).is_empty(),
            "recovering a non-finite position must not accumulate phantom footsteps"
        );
    }

    #[test]
    fn loaded_powered_heater_is_silent_until_power_changes() {
        let mut app = app();
        app.add_systems(Update, play_heater_transitions);
        let heater = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ReactionChamber),
                Thermostat {
                    powered: true,
                    ..default()
                },
                Transform::default(),
            ))
            .id();
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Thermostat>(heater)
            .unwrap()
            .powered = false;
        app.update();
        assert_eq!(take(&mut app)[0].sound, Sfx::HeaterStop);
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Thermostat>(heater)
            .unwrap()
            .powered = true;
        app.update();
        assert_eq!(take(&mut app)[0].sound, Sfx::HeaterStart);
    }

    #[test]
    fn ai_warning_edges_fire_once_and_isolation_cancels_the_impact() {
        let mut app = app();
        app.add_systems(Update, play_ai_transitions);
        app.world_mut().spawn((
            AiDevice::idle("ai.terminal.cargo", DeviceRole::Terminal),
            Transform::default(),
        ));
        app.insert_resource(AiProgress {
            fixtures: vec![RogueFixture {
                spot: "ai.terminal.cargo".into(),
                isolated: false,
                orphaned: false,
                silenced: 0.0,
                attack: AttackPhase::Warning {
                    left: 3.0,
                    target: [1.0, 0.0, 2.0],
                },
            }],
            ..default()
        });
        app.update();
        assert!(
            take(&mut app).is_empty(),
            "loading a committed warning is silent"
        );
        app.world_mut().resource_mut::<AiProgress>().fixtures[0].attack =
            AttackPhase::Recovery { left: 12.0 };
        app.update();
        let heard = take(&mut app);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].sound, Sfx::ElectricalArc);
        assert_eq!(heard[0].position, Vec3::new(1.0, 0.0, 2.0));
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut().resource_mut::<AiProgress>().fixtures[0].attack = AttackPhase::Warning {
            left: 3.0,
            target: [1.0, 0.0, 2.0],
        };
        app.update();
        assert_eq!(take(&mut app)[0].sound, Sfx::AiCharge);
        {
            let mut progress = app.world_mut().resource_mut::<AiProgress>();
            progress.fixtures[0].isolated = true;
            progress.fixtures[0].attack = AttackPhase::Recovery { left: 12.0 };
        }
        app.update();
        let heard: Vec<_> = take(&mut app).iter().map(|heard| heard.sound).collect();
        assert_eq!(heard, [Sfx::LeverStart, Sfx::AiPowerDown]);
    }

    #[test]
    fn machine_panel_cues_follow_claims_and_ignore_overlay_returns() {
        let mut app = App::new();
        app.add_message::<PlaySfx>()
            .add_systems(Update, play_panel_sfx);
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let machine = app.world_mut().spawn_empty().id();
        let take = |app: &mut App| -> Vec<Sfx> {
            app.world_mut()
                .resource_mut::<Messages<PlaySfx>>()
                .drain()
                .map(|cue| cue.0)
                .collect()
        };
        app.update();
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() =
            InteractionMode::UsingMachine(machine);
        app.update();
        assert_eq!(take(&mut app), [Sfx::UiOpen]);
        app.update();
        assert!(take(&mut app).is_empty());
        let other_machine = app.world_mut().spawn_empty().id();
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() =
            InteractionMode::UsingMachine(other_machine);
        app.update();
        assert_eq!(take(&mut app), [Sfx::UiOpen]);
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() =
            InteractionMode::ReadingBook(Some(other_machine));
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<PlaySfx>>()
                .drain()
                .next()
                .unwrap()
                .0,
            Sfx::UiOpen
        );
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() =
            InteractionMode::UsingMachine(other_machine);
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<PlaySfx>>()
                .drain()
                .next()
                .unwrap()
                .0,
            Sfx::UiClose
        );
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<Messages<PlaySfx>>()
            .drain()
            .next()
            .is_none());
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() = InteractionMode::Roaming;
        app.update();
        assert_eq!(take(&mut app), [Sfx::UiClose]);
        app.update();
        assert!(take(&mut app).is_empty());
    }

    #[test]
    fn joyeuse_login_logout_and_pause_have_distinct_cues_without_refresh_replay() {
        let mut app = App::new();
        app.add_message::<PlaySfx>()
            .init_resource::<crate::settings::Paused>()
            .add_systems(Update, play_panel_sfx);
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let take = |app: &mut App| -> Vec<Sfx> {
            app.world_mut()
                .resource_mut::<Messages<PlaySfx>>()
                .drain()
                .map(|cue| cue.0)
                .collect()
        };
        app.update();
        assert!(take(&mut app).is_empty());
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() = InteractionMode::AiConsole;
        app.update();
        assert_eq!(take(&mut app), [Sfx::TerminalOn]);
        app.update();
        assert!(take(&mut app).is_empty());
        app.world_mut().resource_mut::<crate::settings::Paused>().0 = true;
        app.update();
        assert_eq!(take(&mut app), [Sfx::UiOpen]);
        app.world_mut().resource_mut::<crate::settings::Paused>().0 = false;
        app.update();
        assert_eq!(take(&mut app), [Sfx::UiClose]);
        *app.world_mut().get_mut::<InteractionMode>(player).unwrap() = InteractionMode::Roaming;
        app.update();
        assert_eq!(take(&mut app), [Sfx::TerminalOff]);
        app.update();
        assert!(take(&mut app).is_empty());
    }

    #[test]
    fn purge_block_audio_baselines_loaded_state_and_ignores_coolant_timer_updates() {
        let mut app = app();
        app.add_systems(Update, play_ai_transitions);
        let position = Vec3::new(2.0, 3.0, 4.0);
        app.world_mut().spawn((
            AiDevice::idle(crate::rogue_ai::CORE, DeviceRole::Core),
            Transform::from_translation(position),
        ));
        let mut progress = AiProgress::default();
        progress.purge.counter = Countermeasure::Thermal { cooled: 1.0 };
        app.insert_resource(progress);
        app.update();
        assert!(
            take(&mut app).is_empty(),
            "restoring a blocked purge is silent"
        );
        app.world_mut().resource_mut::<AiProgress>().purge.counter =
            Countermeasure::Thermal { cooled: 2.0 };
        app.update();
        assert!(
            take(&mut app).is_empty(),
            "partial cooling does not replay an error"
        );
        for (counter, expected) in [
            (Countermeasure::None, Sfx::TerminalConfirm),
            (Countermeasure::Shield, Sfx::TerminalError),
            (Countermeasure::None, Sfx::TerminalConfirm),
            (Countermeasure::Choice, Sfx::TerminalPrompt),
        ] {
            app.world_mut().resource_mut::<AiProgress>().purge.counter = counter;
            app.update();
            assert_eq!(take(&mut app), [EmitWorldSfx::new(expected, position)]);
            app.update();
            assert!(take(&mut app).is_empty());
        }
    }
}
