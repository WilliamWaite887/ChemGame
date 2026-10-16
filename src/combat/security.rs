//! Security's answer to an assault: go after whoever did it.
//!
//! An officer who sees a chemist hit someone — or is the one hit — drops what
//! they are doing and hunts that chemist with the same leashed [`Pursuit`]
//! the Cult's guards use. Outrun them and they give up; get put down and
//! Medical carries you out.

use bevy::prelude::*;
use chem_sim::StatusKind;

use super::{AggroCooldown, Assaulted, Pursuit};
use crate::body::{Bloodstream, Body};
use crate::crew::CrewMember;
use crate::orders::Department;
use crate::utility_ai::{ControlOwner, CurrentAction, LocomotionOwner};

/// Slower than a walking chemist (4.2), so walking away works, slowly, and
/// sprinting loses them. First pass, not playtested.
pub(crate) const SECURITY_SPEED: f32 = 3.8;
/// One officer is a fight a chemist wins with bare fists; two are not.
///
/// Fists land 3.75 damage a second (`melee::FISTS`), so an officer at S a
/// second loses one-on-one whenever S is lower. Against two, the chemist must
/// put both down in turn, soaking roughly `300 * S / 3.75` on the way, so any
/// S above a third of the fists wins the pair. 2.5 a second sits at 1.5x in
/// both directions: you finish one officer with about a third of your health
/// left, and two drop you before the first of them falls. Pinned by
/// `tests::one_officer_is_a_fight_you_win_and_two_are_not`.
pub(crate) const SECURITY_HIT_EVERY: f32 = 2.0;
pub(crate) const SECURITY_HIT_BRUTE: i32 = 5;

#[allow(clippy::type_complexity)]
pub(crate) fn security_responds(
    mut commands: Commands,
    mut assaults: MessageReader<Assaulted>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    victims: Query<&Transform>,
    mut officers: Query<
        (
            Entity,
            &CrewMember,
            &Transform,
            &Body,
            Option<&Bloodstream>,
            Option<&CurrentAction>,
            &mut ControlOwner,
            &mut LocomotionOwner,
        ),
        (
            With<crate::utility_ai::UtilityAgent>,
            Without<Pursuit>,
            Without<AggroCooldown>,
        ),
    >,
    smoke: crate::air::SmokeSight,
    mut supplies: Option<ResMut<crate::utility_ai::DepartmentSupplies>>,
) {
    for assault in assaults.read() {
        let Ok(victim_at) = victims.get(assault.target).map(|at| at.translation) else {
            continue;
        };
        for (officer, member, at, body, blood, action, mut owner, mut locomotion) in &mut officers {
            if Department::from_role(&member.role) != Some(Department::Security)
                || body.0.collapsed
                || blood.is_some_and(|blood| {
                    blood.0.incapacitated() || blood.0.status(StatusKind::Pacified).intensity > 0.0
                })
            {
                continue;
            }
            let hit = officer == assault.target;
            if !hit
                && !crate::crew::seen_by_crew(
                    areas.as_deref(),
                    assault.target,
                    victim_at,
                    [(officer, at.translation)],
                    smoke.get(),
                )
            {
                continue;
            }
            // The same hand-off a Cult sentry makes. Someone mid-visit or
            // mid-errand for a script cannot be pulled off it, and stays put.
            if crate::utility_ai::interrupt_utility_action(
                &mut commands,
                officer,
                action,
                &mut owner,
                &mut locomotion,
                ControlOwner::Pursuit,
                LocomotionOwner::Pursuit,
            )
            .is_err()
            {
                continue;
            }
            // An idle resident may still carry a parked legacy route, and
            // `utility_ai::invariants` allows one locomotion component, not
            // two — the same strip Medical admission does.
            commands
                .entity(officer)
                .remove::<crate::crew::CrewRoute>()
                .insert(
                    Pursuit::new(SECURITY_SPEED, SECURITY_HIT_EVERY, SECURITY_HIT_BRUTE)
                        .with_notice()
                        .at(assault.actor),
                );
            // A chase goes through the restraint kit.
            if let Some(supplies) = supplies.as_deref_mut() {
                supplies.use_up(
                    Department::Security,
                    crate::utility_ai::security_asks::KIT_USE_DRAW,
                );
            }
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: officer,
                    item: None,
                    kind: crate::stagecraft::ActionKind::CultNotice,
                    target: at.translation,
                },
            );
            crate::speech::say(
                &mut commands,
                officer,
                if hit {
                    "You'll regret that."
                } else {
                    "Stop right there!"
                },
                crate::speech::SpeechTone::Urgent,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utility_ai::{UtilityAgent, UtilityControlBundle};

    /// How a fight ends.
    #[derive(Debug)]
    enum Outcome {
        /// Every officer down; this much damage taken getting there.
        Won(i32),
        /// The chemist down, with this many officers already down.
        Lost(usize),
    }

    /// A chemist trading bare-fisted punches with `officers` Security
    /// officers who are already on them, through the real swing and the real
    /// pursuit, until one side is on the floor.
    fn fistfight_against(officers: usize) -> Outcome {
        use crate::body::ApplyHeldRequested;
        use crate::containers::Hand;
        use crate::hazards::HazardFelt;
        use crate::lab::{Bounds, WalkableAreas};
        use crate::nav::NavGraph;
        use crate::player::Chemist;
        use bevy_replicon::prelude::*;
        use std::time::Duration;

        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -1.0,
                max_x: 12.0,
                min_z: -2.0,
                max_z: 2.0,
            },
            None,
        );
        let mut app = App::new();
        app.insert_resource(crate::threat::Authored::<crate::arc::ArcScript>(
            ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap(),
        ))
        .insert_resource(NavGraph::build(&areas, 0.0))
        .insert_resource(areas)
        .init_resource::<Time>()
        .add_message::<FromClient<ApplyHeldRequested>>()
        .add_message::<Assaulted>()
        .add_message::<ToClients<HazardFelt>>()
        .add_systems(
            Update,
            (
                super::super::melee::handle_melee,
                super::super::run_pursuers,
            )
                .chain(),
        );
        let chemist = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(5.0, 0.0, 0.0),
            ))
            .id();
        let side = [Vec3::new(4.2, 0.0, 0.0), Vec3::new(5.8, 0.0, 0.0)];
        let officers: Vec<Entity> = side[..officers]
            .iter()
            .map(|at| {
                app.world_mut()
                    .spawn((
                        Body::default(),
                        Bloodstream::default(),
                        Transform::from_translation(*at),
                        Pursuit::new(SECURITY_SPEED, SECURITY_HIT_EVERY, SECURITY_HIT_BRUTE)
                            .with_notice()
                            .at(chemist),
                    ))
                    .id()
            })
            .collect();

        for _ in 0..1200 {
            let down =
                |app: &App, entity: Entity| app.world().get::<Body>(entity).unwrap().0.collapsed;
            if down(&app, chemist) {
                return Outcome::Lost(
                    officers
                        .iter()
                        .filter(|officer| down(&app, **officer))
                        .count(),
                );
            }
            let Some(target) = officers
                .iter()
                .copied()
                .find(|officer| !down(&app, *officer))
            else {
                let taken = app.world().get::<Body>(chemist).unwrap().0.total();
                return Outcome::Won(taken.as_f32().round() as i32);
            };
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
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(0.1));
            app.update();
        }
        panic!("two minutes of fighting and nobody fell");
    }

    /// Both by a clear margin, not a coin toss: the first tuning (6 every
    /// 1.5s) was a dead heat, 96 damage each at the 26-second mark.
    #[test]
    fn one_officer_is_a_fight_you_win_and_two_are_not() {
        match fistfight_against(1) {
            Outcome::Won(taken) => assert!(taken <= 75, "won, but only just: {taken} taken"),
            lost => panic!("one officer should lose to bare fists: {lost:?}"),
        }
        match fistfight_against(2) {
            Outcome::Lost(0) => {}
            outcome => panic!("two officers should drop you before either falls: {outcome:?}"),
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.insert_resource(crate::lab::WalkableAreas::from_floor_plan())
            .add_message::<Assaulted>()
            .add_systems(Update, security_responds);
        app
    }

    fn crew(app: &mut App, role: &str, at: Vec3, seed: u64) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: format!("{role} {seed}"),
                    role: role.into(),
                },
                Transform::from_translation(at),
                Body::default(),
                UtilityControlBundle::new(UtilityAgent::new(seed, 0)),
            ))
            .id()
    }

    fn assault(app: &mut App, actor: Entity, target: Entity) {
        app.world_mut().write_message(Assaulted {
            actor,
            target,
            armed: false,
        });
        app.update();
    }

    fn hunting(app: &App, officer: Entity) -> bool {
        app.world().get::<Pursuit>(officer).is_some()
            && app.world().get::<ControlOwner>(officer) == Some(&ControlOwner::Pursuit)
    }

    #[test]
    fn an_officer_who_sees_an_assault_goes_after_the_attacker() {
        let mut app = app();
        let chemist = app.world_mut().spawn_empty().id();
        let victim = crew(&mut app, "Service", Vec3::ZERO, 1);
        let officer = crew(&mut app, "Security", Vec3::new(0.5, 0.0, 0.0), 2);
        app.world_mut()
            .entity_mut(officer)
            .insert(crate::crew::CrewRoute::standing());
        let bystander = crew(&mut app, "Cargo", Vec3::new(-0.5, 0.0, 0.0), 3);
        let elsewhere = crew(&mut app, "Security", Vec3::new(60.0, 0.0, 60.0), 4);

        assault(&mut app, chemist, victim);

        assert!(hunting(&app, officer));
        assert!(
            app.world().get::<crate::crew::CrewRoute>(officer).is_none(),
            "one locomotion component at a time"
        );
        assert_eq!(
            app.world().get::<Pursuit>(officer).unwrap().target,
            Some(chemist)
        );
        assert!(!hunting(&app, bystander), "only Security steps in");
        assert!(!hunting(&app, elsewhere), "nor an officer who saw nothing");
        assert!(!hunting(&app, victim));
    }

    #[test]
    fn an_officer_who_is_hit_hits_back() {
        let mut app = app();
        let chemist = app.world_mut().spawn_empty().id();
        let officer = crew(&mut app, "Security", Vec3::ZERO, 5);
        assault(&mut app, chemist, officer);
        assert!(hunting(&app, officer));
    }

    #[test]
    fn an_officer_already_on_a_scripted_errand_stays_on_it() {
        let mut app = app();
        let chemist = app.world_mut().spawn_empty().id();
        let officer = crew(&mut app, "Security", Vec3::ZERO, 6);
        *app.world_mut().get_mut::<ControlOwner>(officer).unwrap() = ControlOwner::ScriptedErrand;
        assault(&mut app, chemist, officer);
        assert!(!hunting(&app, officer));
    }
}
