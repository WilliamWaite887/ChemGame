//! Security answering a revealed organism, by the department's own
//! residents: rule 4G of `docs/antagonist-expansion-plan.md`, the station
//! acting on its own while the chemist is elsewhere.
//!
//! Once it has changed in the open, up to two officers close in with the same
//! leashed `combat::Pursuit` they use on an assailant, and one farther off
//! walks over. Fighting it holds it off the hatch. Put down, its tissue is
//! there for anyone: an officer at arm's length tries to finish it the way the
//! chemist would. Each try is a roll of the dice and Security only has a few;
//! after that they keep it busy for whoever comes with something better.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{able, changeling_active, finish, ChangelingState, Impostor, Phase, Script};
use crate::arc::{ArcOutcome, Campaign};
use crate::body::{Bloodstream, Body};
use crate::combat::security::{SECURITY_HIT_BRUTE, SECURITY_HIT_EVERY, SECURITY_SPEED};
use crate::combat::{AggroCooldown, Pursuit};
use crate::crew::{CrewMember, CrewRoute, ErrandGoal, StationResident};
use crate::lab::MapReady;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::utility_ai::{
    ControlOwner, CurrentAction, LocomotionOwner, ReturnedOnDischarge, UtilityAgent,
};

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (
            respond
                .after(super::drive_operation)
                .run_if(changeling_active),
            // Ungated, and after the walk resolves in the same frame: the
            // ownership invariants (PostUpdate) must never see an officer
            // under a scripted errand whose errand is already gone.
            return_walkers.after(crate::utility_ai::UtilityAiSet::Navigate),
            // Outside the gate on purpose: it is what runs once the arc is over.
            stand_down_resolved,
        )
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

#[derive(Deserialize, Clone, Debug)]
pub struct SecurityDef {
    /// Tries Security gets at finishing a downed organism, all told.
    pub attempts: u8,
    /// Chance one try seals it for good.
    pub success_chance: f64,
    /// Seconds before the next try after one fails.
    pub retry_seconds: f32,
    /// Said once, when Security first moves on it.
    pub dispatched_line: String,
    /// Shouted by an officer taking up the chase.
    pub halt_line: String,
    pub missed_line: String,
    /// The last try failed.
    pub spent_line: String,
    /// `{officer}`.
    pub contained_line: String,
}

/// Saved with the operation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SecurityRecord {
    /// Tries made at finishing it.
    pub attempts: u8,
    /// Seconds until an officer may try again.
    pub retry_in: f32,
    /// Security has moved on it; said once.
    pub called_out: bool,
}

/// Host-only: an officer hunting the organism.
#[derive(Component)]
pub(super) struct ChangelingHunter;

/// Host-only: an officer walking over to it. Handed back to their own work
/// when the walk ends ([`return_walkers`]).
#[derive(Component)]
pub(super) struct ChangelingWalk;

/// How close an officer must be to try finishing it.
const OFFICER_REACH: f32 = 1.6;
/// How close an officer must be to take up the chase rather than walk over.
const CHASE_METRES: f32 = 12.0;
/// More than two is a crowd, and leaves Security's own work unstaffed.
const MAX_HUNTERS: usize = 2;

/// Security's own residents, whoever is on shift.
type Officers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
        Option<&'static CurrentAction>,
        &'static mut ControlOwner,
        &'static mut LocomotionOwner,
        Has<ChangelingHunter>,
        Has<ChangelingWalk>,
        Has<Pursuit>,
        Has<AggroCooldown>,
    ),
    (With<UtilityAgent>, With<StationResident>, Without<Impostor>),
>;

fn on_duty(member: &CrewMember, body: &Body, blood: Option<&Bloodstream>) -> bool {
    member.role == "Security"
        && !body.0.collapsed
        && !blood.is_some_and(|blood| {
            blood.0.incapacitated()
                || blood.0.status(chem_sim::StatusKind::Pacified).intensity > 0.0
        })
}

fn flat_distance(a: Vec3, b: Vec3) -> f32 {
    Vec2::new(a.x - b.x, a.z - b.z).length()
}

/// Security's whole answer: hunt it while it stands, try to finish it while
/// it is down, and fetch an officer when nobody is near.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn respond(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<ChangelingState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    organisms: Query<
        (
            Entity,
            &Transform,
            &Body,
            Option<&Bloodstream>,
            Has<ReturnedOnDischarge>,
        ),
        With<Impostor>,
    >,
    mut officers: Officers,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let def = &script.0.security;
    let Ok((organism, at, body, blood, in_medical)) = organisms.single() else {
        return;
    };
    let at = at.translation;
    let active = op.revealed && !op.resolved() && !in_medical;
    let standing = able(body, blood);
    let hunt = active && standing;
    let finish_it =
        active && !standing && op.security.attempts < def.attempts && !op.ruptured(&script.0);
    op.security.retry_in = (op.security.retry_in - time.delta_secs()).max(0.0);

    // A try at finishing it, by whichever officer is standing over it.
    if finish_it && op.security.retry_in <= 0.0 {
        let officer = officers
            .iter()
            .find(|(_, member, transform, body, blood, ..)| {
                on_duty(member, body, *blood)
                    && flat_distance(transform.translation, at) <= OFFICER_REACH
                    && (transform.translation.y - at.y).abs() < 1.2
            })
            .map(|(entity, member, ..)| (entity, member.name.clone()));
        if let Some((entity, officer)) = officer {
            op.security.attempts += 1;
            op.security.retry_in = def.retry_seconds;
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: entity,
                    item: None,
                    kind: crate::stagecraft::ActionKind::Apply,
                    target: at,
                },
            );
            if rand::random::<f64>() < def.success_chance {
                op.phase = Phase::Contained;
                finish(
                    &mut campaign,
                    arc.as_deref().map(|a| &a.0),
                    op.campaign,
                    ArcOutcome::StoppedByDepartments,
                    &def.contained_line.replace("{officer}", &officer),
                    &mut radio,
                );
                return;
            }
            let line = if op.security.attempts >= def.attempts {
                &def.spent_line
            } else {
                &def.missed_line
            };
            radio.push(
                RadioEntry::new(RadioChannel::Security, line.clone())
                    .speaker(officer)
                    .negative(),
            );
        }
    }

    // Hunters stand down once there is nothing standing to hunt; on a lost
    // trail or a downed target `combat` has already stood them down.
    let mut hunters = 0;
    for (officer, member, _, body, blood, _, mut owner, mut locomotion, hunter, _, pursuing, _) in
        &mut officers
    {
        if !hunter {
            continue;
        }
        if !pursuing {
            commands.entity(officer).remove::<ChangelingHunter>();
            continue;
        }
        if !hunt || !on_duty(member, body, blood) {
            crate::combat::stand_down(
                &mut commands,
                officer,
                Some(&mut *owner),
                Some(&mut *locomotion),
                None,
            );
            commands.entity(officer).remove::<ChangelingHunter>();
            continue;
        }
        hunters += 1;
    }

    // Anyone who can be sent: on their feet, at their own work.
    let free = |owner: &ControlOwner, pursuing: bool, cooling: bool| {
        *owner == ControlOwner::UtilityAction && !pursuing && !cooling
    };

    if hunt && hunters < MAX_HUNTERS {
        // Close enough to take up the chase: they set off at a run.
        let mut recruits: Vec<(Entity, f32)> = officers
            .iter()
            .filter(
                |(_, member, transform, body, blood, _, owner, _, _, _, pursuing, cooling)| {
                    on_duty(member, body, *blood)
                        && free(owner, *pursuing, *cooling)
                        && transform.translation.distance(at) <= CHASE_METRES
                },
            )
            .map(|(entity, _, transform, ..)| (entity, transform.translation.distance(at)))
            .collect();
        recruits.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (entity, _) in recruits.into_iter().take(MAX_HUNTERS - hunters) {
            let Ok((_, _, transform, _, _, action, mut owner, mut locomotion, ..)) =
                officers.get_mut(entity)
            else {
                continue;
            };
            let from = transform.translation;
            if crate::utility_ai::interrupt_utility_action(
                &mut commands,
                entity,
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
            commands.entity(entity).remove::<CrewRoute>().insert((
                Pursuit::new(SECURITY_SPEED, SECURITY_HIT_EVERY, SECURITY_HIT_BRUTE)
                    .with_notice()
                    .at(organism),
                ChangelingHunter,
            ));
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: entity,
                    item: None,
                    kind: crate::stagecraft::ActionKind::CultNotice,
                    target: from,
                },
            );
            crate::speech::say(
                &mut commands,
                entity,
                def.halt_line.clone(),
                crate::speech::SpeechTone::Urgent,
            );
            hunters += 1;
            call_out(op, def, &mut radio);
        }
    }

    // Where nobody is near enough: someone walks over, briskly.
    let fetch = (hunt && hunters == 0) || (finish_it && op.security.retry_in <= 0.0);
    let walking = officers
        .iter()
        .any(|(_, member, .., walk, _, _)| walk && member.role == "Security");
    if !fetch || walking {
        return;
    }
    let nearest = officers
        .iter()
        .filter(
            |(_, member, _, body, blood, _, owner, _, _, _, pursuing, cooling)| {
                on_duty(member, body, *blood) && free(owner, *pursuing, *cooling)
            },
        )
        .min_by(|a, b| {
            a.2.translation
                .distance(at)
                .total_cmp(&b.2.translation.distance(at))
        })
        .map(|(entity, ..)| entity);
    let Some(entity) = nearest else {
        return;
    };
    let Ok((_, _, _, _, _, action, mut owner, mut locomotion, ..)) = officers.get_mut(entity)
    else {
        return;
    };
    if crate::utility_ai::interrupt_utility_action(
        &mut commands,
        entity,
        action,
        &mut owner,
        &mut locomotion,
        ControlOwner::ScriptedErrand,
        LocomotionOwner::Errand,
    )
    .is_err()
    {
        return;
    }
    // Toward where it is, not toward it: an errand cannot take a body that is
    // on an errand of its own as its goal, and gives up the same frame.
    crate::crew::send_on_urgent_errand(
        &mut commands,
        entity,
        ErrandGoal::Point(Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z)),
        OFFICER_REACH * 0.7,
    );
    commands.entity(entity).insert(ChangelingWalk);
    call_out(op, def, &mut radio);
}

/// Said once per operation, when Security first moves on it.
fn call_out(op: &mut super::Operation, def: &SecurityDef, radio: &mut RadioLog) {
    if op.security.called_out {
        return;
    }
    op.security.called_out = true;
    radio.push(
        RadioEntry::new(RadioChannel::Security, def.dispatched_line.clone())
            .speaker("Warden Bex")
            .urgent(),
    );
}

/// Hands a walking officer back to their own work the frame the walk ends,
/// before the ownership invariants see a scripted errand with no errand.
pub(super) fn return_walkers(
    mut commands: Commands,
    mut resolved: MessageReader<crate::crew::ErrandResolved>,
    mut walkers: Query<(&mut ControlOwner, &mut LocomotionOwner), With<ChangelingWalk>>,
) {
    for done in resolved.read() {
        let Ok((mut owner, mut locomotion)) = walkers.get_mut(done.walker) else {
            continue;
        };
        commands.entity(done.walker).remove::<ChangelingWalk>();
        if crate::utility_ai::try_handoff(
            &mut owner,
            ControlOwner::ScriptedErrand,
            ControlOwner::UtilityAction,
        )
        .is_ok()
        {
            *locomotion = LocomotionOwner::None;
        }
    }
}

/// The arc is over, however it ended: anyone still hunting on its behalf
/// goes back to work. `respond` stops with the arc, so it cannot.
pub(super) fn stand_down_resolved(
    mut commands: Commands,
    state: Res<ChangelingState>,
    mut hunters: Query<(Entity, &mut ControlOwner, &mut LocomotionOwner), With<ChangelingHunter>>,
) {
    if state.0.as_ref().is_none_or(super::Operation::resolved) {
        for (officer, mut owner, mut locomotion) in &mut hunters {
            crate::combat::stand_down(
                &mut commands,
                officer,
                Some(&mut *owner),
                Some(&mut *locomotion),
                None,
            );
            commands.entity(officer).remove::<ChangelingHunter>();
        }
    }
}
