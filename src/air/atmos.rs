//! The Atmos air handler, when it goes wrong.
//!
//! One plant in Atmos/Utility feeds every department vent (`ai.hub.air`).
//! Engineering services it like its other equipment, and like that equipment
//! it can fault (`utility_ai::engineering`, bounded by the same director).
//! While it is faulted, a jammed mix valve bleeds a contaminant down one
//! department's line, a puff out of that vent every few seconds, until
//! Engineering repairs it.
//!
//! Nothing new carries the consequences; the leak is ordinary vent smoke:
//! crew cough, leave and report the vent coughing (a room, never a cause),
//! anyone hurt becomes a Medical case, the scrubber loads up with caustic
//! crust and wants a wash. Shutting that department's duct valve in
//! maintenance holds the leak out, at the price of stale air.

use bevy::prelude::*;
use rand::prelude::*;
use serde::Deserialize;

use super::AirTuning;
use crate::chem_data::ChemDb;
use crate::hazards::{Accidental, SmokeKind};
use crate::lab::CrisisSpots;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::rogue_ai::{DuctValve, VentSmoke};
use crate::utility_ai::{EngineeringAssetState, EngineeringWorkState, IncidentId, AIR_HANDLER};

/// `atmos` in `station.air.ron`.
#[derive(Deserialize, Clone, Debug)]
pub struct LeakTuning {
    /// What a jammed mix valve bleeds into a line.
    pub reagent: String,
    /// Units per puff out of the vent.
    pub units: u32,
    /// Seconds between puffs.
    pub every_seconds: f32,
    /// Radius of the jet out of the grille, metres.
    pub footprint: f32,
}

/// The leak in progress. Host only.
#[derive(Resource, Default)]
pub struct Leak {
    /// The fault it belongs to.
    incident: Option<IncidentId>,
    /// The `ai.vent.*` it comes out of.
    vent: Option<String>,
    next: f32,
}

/// How far in front of the grille a puff comes out, metres.
const OUT_OF_GRILLE: f32 = 0.7;

pub(super) fn register(app: &mut App) {
    app.init_resource::<Leak>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            |mut leak: ResMut<Leak>| {
                *leak = Leak::default();
            },
        )
        .add_systems(
            Update,
            leak_from_atmos
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        );
}

/// The air handler's current fault, if it has one.
fn fault(work: &EngineeringWorkState) -> Option<IncidentId> {
    match work.asset(AIR_HANDLER)?.state {
        EngineeringAssetState::Faulted { incident, .. }
        | EngineeringAssetState::AwaitingRemedy { incident, .. } => Some(incident),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn leak_from_atmos(
    mut commands: Commands,
    time: Res<Time>,
    tuning: Option<Res<AirTuning>>,
    db: Option<Res<ChemDb>>,
    work: Option<Res<EngineeringWorkState>>,
    spots: Option<Res<CrisisSpots>>,
    valves: Query<&DuctValve>,
    mut leak: ResMut<Leak>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    let (Some(tuning), Some(db), Some(spots)) = (tuning, db, spots) else {
        return;
    };
    let now = time.elapsed_secs();
    let fault = work.as_deref().and_then(fault);

    if fault != leak.incident {
        let started = fault.is_some();
        let had_leak = leak.incident.is_some();
        *leak = Leak {
            incident: fault,
            // One line, picked when the valve jams. Which department it
            // reaches is something the station has to find out.
            vent: fault.and_then(|_| {
                valves
                    .iter()
                    .map(|valve| valve.vent.clone())
                    .collect::<Vec<_>>()
                    .choose(&mut rand::rng())
                    .cloned()
            }),
            next: now,
        };
        let line = if started {
            Some(
                "The Atmos air handler is running rough. Something's bleeding into the vent lines.",
            )
        } else if had_leak {
            Some("The Atmos air handler's running clean again.")
        } else {
            None
        };
        if let (Some(line), Some(radio)) = (line, radio.as_deref_mut()) {
            radio.push(RadioEntry::new(RadioChannel::Engineering, line).urgent());
        }
    }

    let Some(vent) = leak.vent.clone() else {
        return;
    };
    if now < leak.next {
        return;
    }
    let leak_tuning = &tuning.atmos;
    leak.next = now + leak_tuning.every_seconds;
    // A shut duct holds it out: that is the point of the valve.
    let open = valves
        .iter()
        .find(|valve| valve.vent == vent)
        .is_some_and(|valve| valve.open);
    let (true, Some(grille), Some(reagent)) = (
        open,
        spots.get(&vent),
        db.reagents.id_of(&leak_tuning.reagent),
    ) else {
        return;
    };
    let mut payload = chem_sim::Solution::unbounded();
    let _ = payload.add(reagent, chem_sim::Units::whole(leak_tuning.units as i32));
    let origin = grille.translation + grille.rotation * Vec3::Z * OUT_OF_GRILLE;
    if let Some(cloud) = crate::hazards::spawn_smoke(
        &mut commands,
        SmokeKind::Duct,
        leak_tuning.footprint,
        payload,
        None,
        origin,
    ) {
        commands
            .entity(cloud)
            .insert((Accidental, VentSmoke::from(&vent)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utility_ai::{IncidentKind, IncidentLedger, JobDomain, Normalized};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .insert_resource(AirTuning::shipped())
            .insert_resource(CrisisSpots::authored())
            .init_resource::<EngineeringWorkState>()
            .init_resource::<IncidentLedger>()
            .init_resource::<RadioLog>()
            .init_resource::<Leak>()
            .add_systems(Update, leak_from_atmos);
        app.world_mut().spawn(DuctValve {
            vent: "ai.vent.medical".into(),
            open: true,
            flowing: false,
        });
        app
    }

    fn jam(app: &mut App) {
        let incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::EquipmentFailure,
                JobDomain::Engineering,
                Entity::PLACEHOLDER,
                None,
                Vec3::ZERO,
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .unwrap();
        app.world_mut()
            .resource_mut::<EngineeringWorkState>()
            .asset_mut(AIR_HANDLER)
            .unwrap()
            .state = EngineeringAssetState::Faulted {
            incident,
            severity: Normalized::new(0.5).unwrap(),
        };
    }

    fn clouds(app: &mut App) -> usize {
        app.world_mut()
            .query_filtered::<(), (With<crate::hazards::SmokeCloud>, With<Accidental>)>()
            .iter(app.world())
            .count()
    }

    #[test]
    fn a_faulted_air_handler_bleeds_out_of_a_vent_until_it_is_repaired() {
        let mut app = app();
        app.update();
        assert_eq!(clouds(&mut app), 0, "a healthy air handler leaks nothing");

        jam(&mut app);
        app.update();
        assert_eq!(clouds(&mut app), 1, "the first puff comes straight away");
        assert!(app
            .world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .any(|entry| entry.text.contains("running rough")));

        app.world_mut()
            .resource_mut::<EngineeringWorkState>()
            .asset_mut(AIR_HANDLER)
            .unwrap()
            .state = EngineeringAssetState::Operational;
        app.update();
        assert!(app.world().resource::<Leak>().vent.is_none(), "repaired");
    }

    #[test]
    fn a_shut_duct_holds_the_leak_out() {
        let mut app = app();
        for mut valve in app
            .world_mut()
            .query::<&mut DuctValve>()
            .iter_mut(app.world_mut())
        {
            valve.open = false;
        }
        jam(&mut app);
        app.update();
        assert_eq!(clouds(&mut app), 0);
        assert_eq!(
            app.world().resource::<Leak>().vent.as_deref(),
            Some("ai.vent.medical"),
            "the valve is still jammed, it just has nowhere to go"
        );
    }

    #[test]
    fn the_leak_is_something_crew_would_flee() {
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let leak = AirTuning::shipped().atmos;
        let mut payload = chem_sim::Solution::unbounded();
        let _ = payload.add(
            db.reagents.id_of(&leak.reagent).expect("a known reagent"),
            chem_sim::Units::whole(leak.units as i32),
        );
        assert!(super::super::threat::harmful(&payload, &db));
    }
}
