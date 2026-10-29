//! Taking a secured operative to the cells.
//!
//! Cuffing used to despawn him where he stood, so an arrest never passed
//! through Security at all. Now a prisoner who can still walk is led there: the
//! nearest free officer walks him through the back-room door to booking, then
//! into an empty holding cell, where he stays for the rest of the session.
//!
//! A hurt prisoner goes to Medical first. The officer who walks him there
//! stands beside him while he is treated, then walks him on to booking. Medical
//! takes him from that officer and hands him back to custody, never to the
//! utility AI. Before this, an operative hurt in his arrest was refused by
//! Medical for the whole session, and his open injury stopped every further
//! accident in the department he had posed as working for.
//!
//! For a captured operative the arc is already resolved; this is presentation
//! the station can see. Operative transfer failures retain the old fallback.
//! Temporary resident holds wait on failed routes or full cells instead;
//! Security's saved docket owns their bounded release and preserves the roster.
//!
//! Escort legs are transient. Temporary holds are rebuilt from the saved docket
//! and resident position without resetting their remaining time or standing cost.

use bevy::prelude::*;

use super::support::{on_duty, SpyPursuer, SpyWalk};
use super::{CarriesCartridge, SpyOperative};
use crate::body::{Bloodstream, Body};
use crate::combat::{CommittedStrike, InterventionGrounds, Pursuit};
use crate::crew::{
    CrewMember, CrewRoute, Errand, ErrandGoal, ErrandOutcome, ErrandResolved, StationResident,
};
use crate::interaction::Interactable;
use crate::lab::MapReady;
use crate::utility_ai::{
    BroughtInCustody, ControlOwner, CurrentAction, LocomotionOwner, UtilityAgent, UtilitySpots,
};

const BOOKING_SPOT: &str = "security.booking";
/// Behind the counter, where the escort books him in.
const BOOKING_OFFICER_SPOT: &str = "security.booking.officer";
const CELL_SPOTS: [&str; 2] = ["security.cell.1", "security.cell.2"];
/// How long he stands at the booking desk being processed.
const BOOKING_SECONDS: f32 = 4.0;
/// The escort stops this far short, in the corridor outside a cell rather
/// than in its 1.5 m opening, where he would block the prisoner going in.
/// The cell spots sit 2.5 m inside the opening, so this must clear that.
const ESCORT_REACH: f32 = 3.5;
/// Close enough to be standing at the terminal behind the counter.
const DESK_REACH: f32 = 0.5;
/// Where a guard stands while Medical treats his prisoner: beside him, clear
/// of the 0.72 m body spacing.
const GUARD_REACH: f32 = 1.5;
/// How far Medical may move the prisoner (onto a bed) before his guard follows.
const GUARD_DRIFT: f32 = 3.0;

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        // Ungated by the arc, which has already ended by the time he is cuffed;
        // after the walk resolves, like `case::return_walkers`.
        escort_prisoners
            .after(crate::utility_ai::UtilityAiSet::Navigate)
            .after(crate::security_case::suspects::update)
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> (App, Entity) {
        let mut app = App::new();
        let mut spots = UtilitySpots::default();
        spots.insert(BOOKING_SPOT, Vec3::ZERO, 1);
        for (index, id) in CELL_SPOTS.iter().enumerate() {
            spots.insert(*id, Vec3::X * (index + 1) as f32, 1);
        }
        app.init_resource::<Time>()
            .insert_resource(spots)
            .add_message::<ErrandResolved>()
            .add_systems(Update, escort_prisoners);
        for cell in 0..2 {
            app.world_mut().spawn((
                Transform::default(),
                Prisoner {
                    leg: Leg::Held(cell),
                    temporary: false,
                    guard: None,
                },
                ControlOwner::ScriptedErrand,
                LocomotionOwner::CrewRoute,
            ));
        }
        let held = app
            .world_mut()
            .spawn((
                Transform::default(),
                Prisoner {
                    leg: Leg::Booking(0.0),
                    temporary: true,
                    guard: None,
                },
                ControlOwner::ScriptedErrand,
                LocomotionOwner::None,
            ))
            .id();
        (app, held)
    }
    #[test]
    fn an_innocent_is_preserved_when_both_cells_are_full() {
        let (mut app, held) = app();
        app.update();
        assert!(app.world().get_entity(held).is_ok());
        assert!(matches!(
            app.world().get::<Prisoner>(held).unwrap().leg,
            Leg::Booking(_)
        ));
    }
    #[test]
    fn unreachable_booking_or_missing_map_spots_never_despawn_an_innocent() {
        let (mut app, held) = app();
        app.world_mut().get_mut::<Prisoner>(held).unwrap().leg = Leg::ToBooking;
        app.world_mut().write_message(ErrandResolved {
            walker: held,
            outcome: ErrandOutcome::Unreachable,
        });
        app.update();
        assert!(app.world().get_entity(held).is_ok());
        app.world_mut().get_mut::<Prisoner>(held).unwrap().leg = Leg::AwaitingBookingEscort;
        app.insert_resource(UtilitySpots::default());
        app.update();
        assert!(app.world().get_entity(held).is_ok());
    }
}

/// A cuffed operative on the way to, or in, a holding cell. Host-only.
#[derive(Component, Debug, Default)]
pub(crate) struct Prisoner {
    leg: Leg,
    temporary: bool,
    /// The officer who walked him to Medical and stands by while he is
    /// treated, then walks him on to booking.
    guard: Option<Entity>,
}
impl Prisoner {
    pub(crate) fn temporary() -> Self {
        Self {
            temporary: true,
            ..default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Leg {
    /// Waiting for an officer to walk him to booking.
    #[default]
    AwaitingBookingEscort,
    ToBooking,
    Booking(f32),
    AwaitingCellEscort(usize),
    ToCell(usize),
    Held(usize),
    /// Hurt: waiting for an officer to walk him to Medical before anything else.
    AwaitingMedicalEscort,
    ToMedical,
    /// In Medical's hands, his guard beside him, until he is discharged.
    InMedical,
}

impl Leg {
    fn cell(self) -> Option<usize> {
        match self {
            Leg::AwaitingCellEscort(cell) | Leg::ToCell(cell) | Leg::Held(cell) => Some(cell),
            _ => None,
        }
    }
}

/// Replaces despawning a secured operative. One who has collapsed is carried
/// off as before; anyone else stops being the operative and becomes a
/// [`Prisoner`]. A sedated one is led in once he comes round (an errand
/// waits out sedation), and one in Medical's hands once they let him go.
pub(super) fn take_into_custody(
    commands: &mut Commands,
    operative: Entity,
    collapsed: bool,
    name: &str,
) {
    if collapsed {
        commands.entity(operative).despawn();
        return;
    }
    commands
        .entity(operative)
        .remove::<(
            SpyOperative,
            InterventionGrounds,
            CommittedStrike,
            CarriesCartridge,
        )>()
        .insert((
            Prisoner::default(),
            Interactable::new(format!("{name} — In custody")),
        ));
}

/// Security officers who may be sent, or who are already guarding.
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
    ),
    (
        With<UtilityAgent>,
        With<StationResident>,
        Without<Prisoner>,
        Without<SpyPursuer>,
        Without<Pursuit>,
        Without<SpyWalk>,
    ),
>;

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(super) fn escort_prisoners(
    mut commands: Commands,
    time: Res<Time>,
    spots: Option<Res<UtilitySpots>>,
    departments: Option<Res<crate::crew::Departments>>,
    incidents: Option<Res<crate::utility_ai::IncidentLedger>>,
    mut resolved: MessageReader<ErrandResolved>,
    mut prisoners: Query<(
        Entity,
        &Transform,
        &mut Prisoner,
        Option<&CurrentAction>,
        &mut ControlOwner,
        &mut LocomotionOwner,
        Option<&CrewMember>,
    )>,
    mut officers: Officers,
) {
    let finished: Vec<ErrandResolved> = resolved.read().copied().collect();
    let Some(spots) = spots else {
        return;
    };
    let point = |id: &str| {
        spots
            .get(id)
            .map(|spot| Vec3::new(spot.at.x, crate::crew::BODY_OFFSET, spot.at.z))
    };
    // Medical's floor, where a hurt prisoner is brought before anything else.
    let medical = departments
        .as_deref()
        .and_then(|departments| departments.home("Medical"))
        .map(|at| Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z));
    let hurt = |patient: Entity| {
        incidents
            .as_deref()
            .is_some_and(|incidents| crate::utility_ai::needs_treatment(incidents, patient))
    };
    let mut taken: Vec<usize> = prisoners
        .iter()
        .filter_map(|(_, _, prisoner, ..)| prisoner.leg.cell())
        .collect();

    // A guard whose walk has ended stands where he is, before the ownership
    // invariants see a scripted errand with no errand.
    let guards: Vec<Entity> = prisoners
        .iter()
        .filter(|(_, _, prisoner, ..)| matches!(prisoner.leg, Leg::ToMedical | Leg::InMedical))
        .filter_map(|(_, _, prisoner, ..)| prisoner.guard)
        .collect();
    for done in finished.iter().filter(|done| guards.contains(&done.walker)) {
        if let Ok((.., owner, mut locomotion)) = officers.get_mut(done.walker) {
            if *owner == ControlOwner::ScriptedErrand && *locomotion == LocomotionOwner::Errand {
                commands
                    .entity(done.walker)
                    .remove::<Errand>()
                    .insert(CrewRoute::standing());
                *locomotion = LocomotionOwner::CrewRoute;
            }
        }
    }

    for (entity, transform, mut prisoner, action, mut owner, mut locomotion, member) in
        &mut prisoners
    {
        let outcome = finished
            .iter()
            .find(|done| done.walker == entity)
            .map(|done| done.outcome);
        let at = transform.translation;
        if prisoner.leg == Leg::InMedical {
            if hurt(entity) || *owner == ControlOwner::MedicalTransport {
                prisoner.guard = prisoner
                    .guard
                    .filter(|guard| stand_by(&mut commands, &mut officers, *guard, at));
                continue;
            }
            // Treated and handed back. His guard walks him on to booking.
            commands.entity(entity).remove::<BroughtInCustody>();
            if let Some(member) = member {
                commands
                    .entity(entity)
                    .insert(Interactable::new(format!("{} — In custody", member.name)));
            }
            prisoner.leg = Leg::AwaitingBookingEscort;
        }
        if *owner == ControlOwner::MedicalTransport {
            // Medical took him before he was brought in (he collapsed on the
            // way, say). Once they let him go he is walked in afresh.
            release_guard(&mut commands, &mut officers, prisoner.guard.take());
            prisoner.leg = Leg::AwaitingBookingEscort;
            continue;
        }
        if *owner == ControlOwner::Incapacitated {
            continue;
        }
        // Hurt: Medical first, from wherever he is waiting.
        if medical.is_some()
            && hurt(entity)
            && matches!(
                prisoner.leg,
                Leg::AwaitingBookingEscort | Leg::AwaitingCellEscort(_) | Leg::Held(_)
            )
        {
            prisoner.leg = Leg::AwaitingMedicalEscort;
        }
        let goal = match prisoner.leg {
            Leg::AwaitingBookingEscort => point(BOOKING_SPOT),
            Leg::AwaitingCellEscort(cell) => point(CELL_SPOTS[cell]),
            Leg::AwaitingMedicalEscort => medical,
            Leg::ToMedical => {
                // Arrived, or no way in: Medical has him from here either way,
                // and comes to him if he could not get to them.
                if outcome.is_some() {
                    commands
                        .entity(entity)
                        .remove::<Errand>()
                        .insert((CrewRoute::standing(), BroughtInCustody));
                    *locomotion = LocomotionOwner::CrewRoute;
                    prisoner.leg = Leg::InMedical;
                }
                continue;
            }
            Leg::ToBooking | Leg::ToCell(_) => {
                match outcome {
                    Some(ErrandOutcome::Arrived) => {
                        commands.entity(entity).insert(CrewRoute::standing());
                        *locomotion = LocomotionOwner::CrewRoute;
                        prisoner.leg = match prisoner.leg {
                            Leg::ToCell(cell) => Leg::Held(cell),
                            _ => Leg::Booking(BOOKING_SECONDS),
                        };
                    }
                    Some(ErrandOutcome::Unreachable) => {
                        if prisoner.temporary {
                            prisoner.leg = Leg::Booking(BOOKING_SECONDS);
                            *locomotion = LocomotionOwner::None;
                        } else {
                            commands.entity(entity).despawn();
                        }
                    }
                    None => {}
                }
                continue;
            }
            Leg::Booking(left) => {
                let left = left - time.delta_secs();
                prisoner.leg = if left > 0.0 {
                    Leg::Booking(left)
                } else if let Some(cell) = (0..CELL_SPOTS.len()).find(|cell| !taken.contains(cell))
                {
                    taken.push(cell);
                    Leg::AwaitingCellEscort(cell)
                } else {
                    if prisoner.temporary {
                        prisoner.leg = Leg::Booking(BOOKING_SECONDS);
                        continue;
                    }
                    // Both cells full: transferred off-station.
                    commands.entity(entity).despawn();
                    continue;
                };
                continue;
            }
            Leg::Held(_) | Leg::InMedical => continue,
        };
        let Some(goal) = goal else {
            if prisoner.temporary {
                continue;
            }
            // A map without cells: the old ending.
            commands.entity(entity).despawn();
            continue;
        };

        // The guard who stood by him at Medical walks him on; otherwise the
        // nearest officer who is free to leave their own work.
        let guard = prisoner.guard.filter(|guard| {
            officers
                .get(*guard)
                .is_ok_and(|(.., owner, _)| *owner == ControlOwner::ScriptedErrand)
        });
        let Some(escort) = guard.or_else(|| {
            officers
                .iter()
                .filter(|(_, member, _, body, blood, _, owner, ..)| {
                    on_duty(member, body, *blood) && **owner == ControlOwner::UtilityAction
                })
                .min_by(|a, b| {
                    a.2.translation
                        .distance_squared(at)
                        .total_cmp(&b.2.translation.distance_squared(at))
                })
                .map(|(escort, ..)| escort)
        }) else {
            continue;
        };
        if *owner != ControlOwner::ScriptedErrand
            && crate::utility_ai::interrupt_utility_action(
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
            continue;
        }
        let Ok((_, _, _, _, _, action, mut escort_owner, mut escort_locomotion)) =
            officers.get_mut(escort)
        else {
            continue;
        };
        // A guard is already ours; anyone else leaves their own work.
        if guard.is_none()
            && crate::utility_ai::interrupt_utility_action(
                &mut commands,
                escort,
                action,
                &mut escort_owner,
                &mut escort_locomotion,
                ControlOwner::ScriptedErrand,
                LocomotionOwner::Errand,
            )
            .is_err()
        {
            continue;
        }
        *escort_locomotion = LocomotionOwner::Errand;
        // Booking: he stands at the counter, the escort goes round behind it.
        let (escort_goal, escort_reach) = match prisoner.leg {
            Leg::AwaitingBookingEscort => {
                point(BOOKING_OFFICER_SPOT).map_or((goal, ESCORT_REACH), |desk| (desk, DESK_REACH))
            }
            Leg::AwaitingMedicalEscort => (goal, GUARD_REACH),
            _ => (goal, ESCORT_REACH),
        };
        if prisoner.leg == Leg::AwaitingMedicalEscort {
            // Stays with him through treatment, so no `SpyWalk`, which would
            // hand the escort back to their own work the moment they arrive.
            prisoner.guard = Some(escort);
        } else {
            // Handed back to their own work on arrival by `case::return_walkers`.
            commands.entity(escort).insert(SpyWalk);
            prisoner.guard = None;
        }
        crate::crew::send_on_errand_with_reach(
            &mut commands,
            escort,
            ErrandGoal::Point(escort_goal),
            escort_reach,
        );
        *locomotion = LocomotionOwner::Errand;
        crate::crew::send_on_errand(&mut commands, entity, ErrandGoal::Point(goal));
        prisoner.leg = match prisoner.leg {
            Leg::AwaitingCellEscort(cell) => Leg::ToCell(cell),
            Leg::AwaitingMedicalEscort => Leg::ToMedical,
            _ => Leg::ToBooking,
        };
    }
}

/// Keeps a guard beside a prisoner Medical is treating, following when he is
/// moved onto a bed. False once anything else has taken the guard; the
/// prisoner is then walked on by whoever is free when he is discharged.
fn stand_by(commands: &mut Commands, officers: &mut Officers, guard: Entity, at: Vec3) -> bool {
    let Ok((_, _, transform, _, _, _, owner, mut locomotion)) = officers.get_mut(guard) else {
        return false;
    };
    if *owner != ControlOwner::ScriptedErrand {
        return false;
    }
    if *locomotion == LocomotionOwner::CrewRoute
        && crate::nav::flat_distance(transform.translation, at) > GUARD_DRIFT
    {
        crate::crew::send_on_errand_with_reach(
            commands,
            guard,
            ErrandGoal::Point(Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z)),
            GUARD_REACH,
        );
        *locomotion = LocomotionOwner::Errand;
    }
    true
}

/// Hands a guard who is no longer needed back to their own work.
fn release_guard(commands: &mut Commands, officers: &mut Officers, guard: Option<Entity>) {
    let Some(guard) = guard else {
        return;
    };
    let Ok((.., mut owner, mut locomotion)) = officers.get_mut(guard) else {
        return;
    };
    if crate::utility_ai::try_handoff(
        &mut owner,
        ControlOwner::ScriptedErrand,
        ControlOwner::UtilityAction,
    )
    .is_ok()
    {
        *locomotion = LocomotionOwner::None;
        commands.entity(guard).remove::<Errand>();
    }
}
