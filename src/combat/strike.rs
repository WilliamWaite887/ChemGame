//! An opt-in committed strike for new antagonist actors: anticipation, a
//! committed target, a validated impact and a real recovery.
//!
//! `Pursuit` stays what it is — the Cult's and Security's chase. This is for
//! an actor whose own module decides where it walks (the Spy heading for its
//! extraction) and who only lashes out at whoever stands in reach.
//!
//! The warning never drops below [`MIN_STRIKE_WARNING`] simulation seconds:
//! stimulants may shorten the cooldown between strikes, never the wind-up.
//! Real incapacity cancels a wind-up; cosmetic `Stagger` does not. While
//! winding up or recovering the actor's `Errand` is taken away, so it stands
//! still — the owning module re-issues its walk once [`CommittedStrike::busy`]
//! is false.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, DamageKind, StatusKind, Units};

use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::hazards::{HazardFelt, HazardKind};
use crate::lab::Solid;
use crate::player::Chemist;

use super::InterventionGrounds;

/// The floor on anticipation, whatever chemistry the attacker is on.
pub const MIN_STRIKE_WARNING: f32 = 1.0;

/// Wind-up left when the swing clip starts, so the punch lands on the hit
/// rather than a second ahead of it.
const SWING_LEAD: f32 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum StrikePhase {
    Ready {
        cooldown: f32,
    },
    WindingUp {
        left: f32,
        target: Entity,
        swung: bool,
    },
    Recovering {
        left: f32,
    },
}

#[derive(Component, Clone, Copy, Debug)]
pub struct CommittedStrike {
    brute: i32,
    reach: f32,
    warning: f32,
    recovery: f32,
    every: f32,
    phase: StrikePhase,
}

impl CommittedStrike {
    pub fn new(brute: i32, reach: f32, warning: f32, recovery: f32, every: f32) -> Self {
        Self {
            brute,
            reach,
            warning: warning.max(MIN_STRIKE_WARNING),
            recovery,
            every,
            phase: StrikePhase::Ready { cooldown: 0.0 },
        }
    }

    /// Winding up or recovering: the actor must not walk.
    pub fn busy(&self) -> bool {
        !matches!(self.phase, StrikePhase::Ready { .. })
    }

    /// Committed to a blow that has not landed yet: the warning window.
    pub fn winding_up(&self) -> bool {
        matches!(self.phase, StrikePhase::WindingUp { .. })
    }
}

/// Walls, disjoint from the strikers' own mutable `Transform`.
type Solids<'w, 's> = Query<'w, 's, (&'static Transform, &'static Solid), Without<CommittedStrike>>;

fn can_act(body: Option<&Body>, blood: Option<&Bloodstream>) -> bool {
    !body.is_some_and(|body| body.0.collapsed)
        && !blood.is_some_and(|blood| {
            blood.0.incapacitated() || blood.0.status(StatusKind::Pacified).intensity > 0.0
        })
}

fn clear_line(from: Vec3, to: Vec3, solids: &Solids) -> bool {
    !solids.iter().any(|(transform, solid)| {
        crate::interaction::authority_segment_blocked(
            from,
            to,
            transform.translation,
            solid.half_extents,
        )
    })
}

#[allow(clippy::type_complexity)]
pub(crate) fn run_committed_strikes(
    mut commands: Commands,
    time: Res<Time>,
    mut strikers: Query<(
        Entity,
        &mut Transform,
        &mut CommittedStrike,
        Option<&Body>,
        Option<&Bloodstream>,
        Option<&crate::utility_ai::CurrentAction>,
        Option<&mut crate::utility_ai::LocomotionOwner>,
        Has<super::ImpactRecovery>,
    )>,
    mut chemists: Query<(Entity, &Transform, &mut Body, &Chemist), Without<CommittedStrike>>,
    solids: Solids,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let dt = time.delta_secs();
    for (entity, mut transform, mut strike, body, blood, action, mut locomotion, recovering) in
        &mut strikers
    {
        if recovering || !can_act(body, blood) {
            // Real incapacity interrupts; the next attempt starts over.
            strike.phase = StrikePhase::Ready {
                cooldown: strike.every,
            };
            continue;
        }
        let tempo = super::combat_tempo(blood);
        let from = transform.translation;
        strike.phase = match strike.phase {
            StrikePhase::Ready { cooldown } if cooldown > 0.0 => StrikePhase::Ready {
                cooldown: cooldown - dt * tempo,
            },
            StrikePhase::Ready { cooldown } => {
                let target = chemists
                    .iter()
                    .filter(|(_, at, body, _)| {
                        !body.0.collapsed
                            && crate::interaction::authority_target_in_reach(
                                from,
                                at.translation,
                                strike.reach,
                            )
                            && clear_line(from, at.translation, &solids)
                    })
                    .min_by(|a, b| {
                        from.distance_squared(a.1.translation)
                            .total_cmp(&from.distance_squared(b.1.translation))
                    })
                    .map(|(target, at, ..)| (target, at.translation));
                match target {
                    None => StrikePhase::Ready { cooldown },
                    Some((target, at)) => {
                        super::face(&mut transform, at - from);
                        // A utility resident's walk belongs to its action:
                        // drop the action properly rather than pull the
                        // `Errand` out from under it. A scripted walker just
                        // loses its errand.
                        match (action, locomotion.as_deref_mut()) {
                            (Some(action), Some(locomotion)) => {
                                crate::utility_ai::abandon_utility_action(
                                    &mut commands,
                                    entity,
                                    action,
                                    locomotion,
                                );
                            }
                            // Another controller owns its walk (a scripted
                            // fight closing in): leave the walk to it.
                            (None, Some(_)) => {}
                            (_, None) => {
                                commands.entity(entity).remove::<crate::crew::Errand>();
                            }
                        }
                        commands
                            .entity(entity)
                            .insert(InterventionGrounds::ActivelyHostile);
                        // The warning is a visible brace, the same gesture
                        // Security makes on noticing someone; the swing
                        // itself waits for the impact.
                        crate::stagecraft::action(
                            &mut commands,
                            crate::stagecraft::ActionCue {
                                actor: entity,
                                item: None,
                                kind: crate::stagecraft::ActionKind::CultNotice,
                                target: at,
                            },
                        );
                        StrikePhase::WindingUp {
                            left: strike.warning,
                            target,
                            swung: false,
                        }
                    }
                }
            }
            StrikePhase::WindingUp {
                left,
                target,
                mut swung,
            } => {
                // A stimulant never shortens the warning; a sedative drags it.
                let left = left - dt * tempo.min(1.0);
                if left > 0.0 {
                    let toward = chemists.get(target).ok().map(|(_, at, ..)| at.translation);
                    if let Some(toward) = toward {
                        super::face(&mut transform, toward - from);
                    }
                    if !swung && left <= SWING_LEAD {
                        swung = true;
                        crate::stagecraft::action(
                            &mut commands,
                            crate::stagecraft::ActionCue {
                                actor: entity,
                                item: None,
                                kind: crate::stagecraft::ActionKind::Punch,
                                target: toward.unwrap_or(from),
                            },
                        );
                    }
                    StrikePhase::WindingUp {
                        left,
                        target,
                        swung,
                    }
                } else {
                    // The blow lands only if the committed target is still
                    // standing in reach with nothing between them.
                    if let Ok((_, at, mut body, chemist)) = chemists.get_mut(target) {
                        let at = at.translation;
                        if !body.0.collapsed
                            && crate::interaction::authority_target_in_reach(from, at, strike.reach)
                            && clear_line(from, at, &solids)
                        {
                            body.0
                                .apply(Damage::of(DamageKind::Brute, Units::whole(strike.brute)));
                            felt.write(ToClients {
                                targets: SendTargets::Single(chemist.client),
                                message: HazardFelt {
                                    kind: HazardKind::Assault,
                                    strength: 0.9,
                                    from: Some(from),
                                },
                            });
                            if let Some(sounds) = &mut sounds {
                                sounds.write(EmitWorldSfx::new(Sfx::AssaultImpact, at));
                            }
                        }
                    }
                    StrikePhase::Recovering {
                        left: strike.recovery,
                    }
                }
            }
            StrikePhase::Recovering { left } if left > dt => {
                StrikePhase::Recovering { left: left - dt }
            }
            StrikePhase::Recovering { .. } => StrikePhase::Ready {
                cooldown: strike.every,
            },
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<ToClients<HazardFelt>>()
            .add_systems(Update, run_committed_strikes);
        app
    }

    fn chemist(app: &mut App, at: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Transform::from_translation(at),
                Body::default(),
            ))
            .id()
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    fn brute(app: &App, entity: Entity) -> Units {
        app.world().get::<Body>(entity).unwrap().0.damage.brute
    }

    fn hasted() -> Bloodstream {
        let mut blood = Bloodstream::default();
        blood.0.add_status(StatusKind::Hastened, 60.0, 10.0);
        blood
    }

    #[test]
    fn the_warning_holds_a_full_second_even_at_maximum_tempo() {
        let mut app = app();
        let player = chemist(&mut app, Vec3::new(0.0, 0.0, 1.0));
        let striker = app
            .world_mut()
            .spawn((
                Transform::default(),
                CommittedStrike::new(10, 1.5, 0.1, 1.0, 2.0),
                hasted(),
            ))
            .id();
        assert!(super::super::combat_tempo(app.world().get::<Bloodstream>(striker)) > 1.0);

        step(&mut app, 0.05);
        assert!(matches!(
            app.world().get::<CommittedStrike>(striker).unwrap().phase,
            StrikePhase::WindingUp { .. }
        ));
        for _ in 0..9 {
            step(&mut app, 0.1);
        }
        assert_eq!(
            brute(&app, player),
            Units::ZERO,
            "no impact inside one second"
        );
        step(&mut app, 0.2);
        assert_eq!(brute(&app, player), Units::whole(10));
        assert_eq!(
            app.world().get::<InterventionGrounds>(striker),
            Some(&InterventionGrounds::ActivelyHostile),
            "attacking someone is grounds for self-defence"
        );
    }

    #[test]
    fn the_swing_plays_into_the_impact_not_at_commitment() {
        use crate::stagecraft::{ActionCue, ActionKind};
        let mut app = app();
        app.add_message::<ActionCue>();
        let player = chemist(&mut app, Vec3::new(0.0, 0.0, 1.0));
        app.world_mut().spawn((
            Transform::default(),
            CommittedStrike::new(10, 1.5, 1.2, 1.0, 2.0),
        ));
        let drained = |app: &mut App| -> Vec<ActionKind> {
            app.world_mut()
                .resource_mut::<Messages<ActionCue>>()
                .drain()
                .map(|cue| cue.kind)
                .collect()
        };
        step(&mut app, 0.05);
        assert_eq!(
            drained(&mut app),
            vec![ActionKind::CultNotice],
            "a brace, not a punch"
        );
        for _ in 0..8 {
            step(&mut app, 0.1);
        }
        assert!(drained(&mut app).is_empty(), "nothing swings mid-warning");
        assert_eq!(brute(&app, player), Units::ZERO);
        step(&mut app, 0.15);
        assert_eq!(
            drained(&mut app),
            vec![ActionKind::Punch],
            "the swing, just ahead of the hit"
        );
        step(&mut app, 0.3);
        assert_eq!(brute(&app, player), Units::whole(10));
    }

    #[test]
    fn stepping_out_of_reach_after_commitment_makes_it_miss() {
        let mut app = app();
        let player = chemist(&mut app, Vec3::new(0.0, 0.0, 1.0));
        app.world_mut().spawn((
            Transform::default(),
            CommittedStrike::new(10, 1.5, 1.0, 1.0, 2.0),
        ));
        step(&mut app, 0.05);
        app.world_mut()
            .get_mut::<Transform>(player)
            .unwrap()
            .translation = Vec3::new(0.0, 0.0, 5.0);
        step(&mut app, 1.1);
        assert_eq!(brute(&app, player), Units::ZERO);
    }

    #[test]
    fn staff_impact_cancels_a_committed_attack_and_requires_a_new_warning() {
        let mut app = app();
        let player = chemist(&mut app, Vec3::Z);
        let striker = app
            .world_mut()
            .spawn((
                Transform::default(),
                CommittedStrike::new(10, 1.5, 1.0, 1.0, 2.0),
            ))
            .id();
        step(&mut app, 0.05);
        assert!(app
            .world()
            .get::<CommittedStrike>(striker)
            .unwrap()
            .winding_up());
        app.world_mut()
            .entity_mut(striker)
            .insert(super::super::ImpactRecovery { remaining: 0.65 });
        step(&mut app, 1.1);
        assert_eq!(brute(&app, player), Units::ZERO);
        app.world_mut()
            .entity_mut(striker)
            .remove::<super::super::ImpactRecovery>();
        step(&mut app, 2.1);
        step(&mut app, 0.05);
        assert!(app
            .world()
            .get::<CommittedStrike>(striker)
            .unwrap()
            .winding_up());
        assert_eq!(brute(&app, player), Units::ZERO);
    }

    #[test]
    fn real_incapacity_cancels_the_wind_up() {
        let mut app = app();
        let player = chemist(&mut app, Vec3::new(0.0, 0.0, 1.0));
        let striker = app
            .world_mut()
            .spawn((
                Transform::default(),
                CommittedStrike::new(10, 1.5, 1.0, 1.0, 2.0),
                Body::default(),
            ))
            .id();
        step(&mut app, 0.05);
        app.world_mut()
            .get_mut::<Body>(striker)
            .unwrap()
            .0
            .collapsed = true;
        step(&mut app, 1.5);
        assert_eq!(brute(&app, player), Units::ZERO);
        assert!(!app.world().get::<CommittedStrike>(striker).unwrap().busy());
    }

    #[test]
    fn a_strike_is_followed_by_a_real_recovery() {
        let mut app = app();
        chemist(&mut app, Vec3::new(0.0, 0.0, 1.0));
        let striker = app
            .world_mut()
            .spawn((
                Transform::default(),
                CommittedStrike::new(10, 1.5, 1.0, 1.2, 2.0),
            ))
            .id();
        step(&mut app, 0.05);
        step(&mut app, 1.05);
        assert!(matches!(
            app.world().get::<CommittedStrike>(striker).unwrap().phase,
            StrikePhase::Recovering { .. }
        ));
    }
}
