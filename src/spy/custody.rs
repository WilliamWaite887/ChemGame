//! Taking a secured operative to the cells.
//!
//! Cuffing used to despawn him where he stood, so an arrest never passed
//! through Security at all. Now a prisoner who can still walk is led there: the
//! nearest free officer walks him through the back-room door to booking, then
//! into an empty holding cell, where he stays for the rest of the session.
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
    CrewMember, CrewRoute, ErrandGoal, ErrandOutcome, ErrandResolved, StationResident,
};
use crate::interaction::Interactable;
use crate::lab::MapReady;
use crate::utility_ai::{ControlOwner, CurrentAction, LocomotionOwner, UtilityAgent, UtilitySpots};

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

#[allow(clippy::type_complexity)]
pub(super) fn escort_prisoners(
    mut commands: Commands,
    time: Res<Time>,
    spots: Option<Res<UtilitySpots>>,
    mut resolved: MessageReader<ErrandResolved>,
    mut prisoners: Query<(
        Entity,
        &Transform,
        &mut Prisoner,
        Option<&CurrentAction>,
        &mut ControlOwner,
        &mut LocomotionOwner,
    )>,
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
            With<UtilityAgent>,
            With<StationResident>,
            Without<Prisoner>,
            Without<SpyPursuer>,
            Without<Pursuit>,
            Without<SpyWalk>,
        ),
    >,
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
    let mut taken: Vec<usize> = prisoners
        .iter()
        .filter_map(|(_, _, prisoner, ..)| prisoner.leg.cell())
        .collect();

    for (entity, transform, mut prisoner, action, mut owner, mut locomotion) in &mut prisoners {
        let outcome = finished
            .iter()
            .find(|done| done.walker == entity)
            .map(|done| done.outcome);
        if *owner == ControlOwner::MedicalTransport {
            // Medical has him. Once they let him go he is walked in afresh.
            prisoner.leg = Leg::AwaitingBookingEscort;
            continue;
        }
        if *owner == ControlOwner::Incapacitated {
            continue;
        }
        let goal = match prisoner.leg {
            Leg::AwaitingBookingEscort => point(BOOKING_SPOT),
            Leg::AwaitingCellEscort(cell) => point(CELL_SPOTS[cell]),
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
            Leg::Held(_) => continue,
        };
        let Some(goal) = goal else {
            if prisoner.temporary {
                continue;
            }
            // A map without cells: the old ending.
            commands.entity(entity).despawn();
            continue;
        };
        let at = transform.translation;

        // The nearest officer who is free to leave their own work.
        let Some(escort) = officers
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
        else {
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
        if crate::utility_ai::interrupt_utility_action(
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
        // Booking: he stands at the counter, the escort goes round behind it.
        let (escort_goal, escort_reach) = match prisoner.leg {
            Leg::AwaitingBookingEscort => {
                point(BOOKING_OFFICER_SPOT).map_or((goal, ESCORT_REACH), |desk| (desk, DESK_REACH))
            }
            _ => (goal, ESCORT_REACH),
        };
        // Handed back to their own work on arrival by `case::return_walkers`.
        commands.entity(escort).insert(SpyWalk);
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
            _ => Leg::ToBooking,
        };
    }
}
