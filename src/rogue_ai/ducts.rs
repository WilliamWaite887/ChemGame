//! The air net's maintenance end: one duct valve per department vent.
//!
//! `ai.hub.air` feeds every department vent (`station.ai.ron`). Each of those
//! ducts runs through maintenance, and each has a valve there (`duct.*` map
//! spots), down in the tunnels where no camera looks and almost nobody walks.
//!
//! - **Pour** a beaker or bottle into a valve and the dose comes out of that
//!   department's vent as smoke a few seconds later, exposing whoever is in
//!   the cloud through the ordinary smoke pipeline. It works in every career,
//!   rogue AI or not. Only a crew member who sees the pour can say who did it.
//! - **Shut** a valve and the vent drops off the air net: the AI cannot seize
//!   it, and a vent it already holds goes dark. Reopening hands a held vent
//!   back, so a shut duct holds a vent rather than killing it; the vent's own
//!   isolation handle is still the cure. A shut duct leaves the department on
//!   stale air (`DepartmentSupplies::set_stale_air`), so it is never free.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use super::*;
use crate::arc::discovery::{crew_sighting, report as witness_report, where_seen, SIGHT_METRES};
use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{ApplyHeldRequested, Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::containers::{item_in_hand, Container, ContainerKind, InventorySlot};
use crate::crew::CrewMember;
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{Solid, WalkableAreas};
use crate::machines::chemist_entity;
use crate::player::Chemist;

/// Map spots for the valves: `duct.<department>`, one per air-net vent.
const DUCTS: &str = "duct.";
/// Seconds a dose takes from the valve to the department's vent: long enough
/// for whoever poured it to be somewhere else when it arrives.
pub(super) const TRAVEL_SECONDS: f32 = 6.0;
/// How far in front of the grille a pour comes out, metres.
const OUT_OF_GRILLE: f32 = 0.4;
/// Radius of the jet a pour comes out of the grille as, metres.
const DUCT_FOOTPRINT: f32 = 0.75;
/// Suspicion when crew watch a chemist pour something harmful into a duct,
/// the same as the worst illicit dose.
pub(super) const WITNESSED_SUSPICION: i32 = 3;
const SIGHTING_SECONDS: f32 = 0.5;

/// A duct valve's public state. [`AiStation::closed_ducts`] is the record;
/// this is the view of it every peer dresses.
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuctValve {
    /// The `ai.vent.*` this duct feeds.
    pub vent: String,
    pub open: bool,
    /// A dose is on its way to the vent.
    pub flowing: bool,
}

/// A dose on its way down a duct. Host only.
struct InFlight {
    dose: chem_sim::Solution,
    /// Only set when a crew member saw the pour.
    owner: Option<Entity>,
    left: f32,
}

/// Host-only companion to [`DuctValve`].
// ponytail: an in-flight dose is not saved; a reload inside the travel time
// loses it. Move it into AiStation if anyone ever notices.
#[derive(Component, Default)]
pub(super) struct Duct(Option<InFlight>);

/// A vent cloud nobody has reported yet. Host only.
#[derive(Component)]
pub(crate) struct VentSmoke {
    vent: String,
}

impl VentSmoke {
    /// A cloud out of the `ai.vent.*` grille `vent`, for crew to report.
    pub(crate) fn from(vent: &str) -> Self {
        Self {
            vent: vent.to_string(),
        }
    }
}

/// The vents the Atmos air handler feeds. The Bridge's two vents hang off the
/// core itself and guard the purge, so they get no duct.
fn air_net(script: &AiScript) -> impl Iterator<Item = &str> {
    script
        .fixtures
        .iter()
        .filter(|fixture| fixture.parent == AIR_HUB)
        .map(|fixture| fixture.id.as_str())
}

/// `ai.vent.medical` to `duct.medical`.
fn duct_spot(vent: &str) -> Option<String> {
    vent.strip_prefix(VENTS)
        .map(|name| format!("{DUCTS}{name}"))
}

fn department_name(vent: &str) -> String {
    network::department_of(vent)
        .map_or_else(|| "station".into(), |department| format!("{department:?}"))
}

fn label(vent: &str, open: bool) -> String {
    let department = department_name(vent);
    if open {
        format!("{department} air duct: shut valve")
    } else {
        format!("{department} air duct, shut (air going stale): open valve")
    }
}

fn feedback(text: String) -> RadioEntry {
    RadioEntry::new(RadioChannel::Engineering, text).silent()
}

/// Keeps one replicated valve per air-net duct on the map, mirrors the saved
/// valve list onto it, and tells the departments whose air is going stale.
pub(super) fn sync(
    mut commands: Commands,
    script: Res<Script>,
    spots: Res<CrisisSpots>,
    station: Res<AiStation>,
    supplies: Option<ResMut<crate::utility_ai::DepartmentSupplies>>,
    mut valves: Query<(&mut DuctValve, &mut Interactable, &Duct)>,
) {
    if let Some(mut supplies) = supplies {
        supplies.set_stale_air(
            station
                .closed_ducts
                .iter()
                .filter_map(|vent| network::department_of(vent))
                .collect(),
        );
    }
    for vent in air_net(&script) {
        let Some(at) = duct_spot(vent).and_then(|spot| spots.get(&spot)) else {
            continue;
        };
        let open = !station.closed_ducts.iter().any(|shut| shut == vent);
        if let Some((mut valve, mut prompt, duct)) =
            valves.iter_mut().find(|(valve, ..)| valve.vent == vent)
        {
            let flowing = duct.0.is_some();
            if valve.open != open || valve.flowing != flowing {
                valve.open = open;
                valve.flowing = flowing;
            }
            let wanted = label(vent, open);
            if prompt.label != wanted {
                prompt.label = wanted;
            }
            continue;
        }
        commands.spawn((
            Interactable::new(label(vent, open)),
            DuctValve {
                vent: vent.to_string(),
                open,
                flowing: false,
            },
            Duct::default(),
            at,
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

/// Turns a valve. Shutting takes its vent off the air net; reopening relinks a
/// vent the AI still holds, and says so.
#[allow(clippy::too_many_arguments)]
pub(super) fn toggle(
    mut requests: MessageReader<FromClient<InteractRequested>>,
    script: Res<Script>,
    campaign: Option<Res<Campaign>>,
    actors: console::Actors,
    valves: Query<(&DuctValve, &Transform)>,
    mut station: ResMut<AiStation>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
) {
    let arc_live = campaign
        .as_deref()
        .is_some_and(|campaign| running(campaign, &progress));
    for request in requests.read() {
        let Ok((valve, at)) = valves.get(request.target) else {
            continue;
        };
        if actors
            .reach(request.client_id, request.target, at.translation)
            .is_none()
        {
            continue;
        }
        let department = department_name(&valve.vent);
        let was_open = !station.closed_ducts.contains(&valve.vent);
        let line = if was_open {
            station.closed_ducts.push(valve.vent.clone());
            if arc_live {
                network::set_duct(&mut progress, &script, &valve.vent, false);
            }
            format!("The {department} duct valve turns shut. Air stops moving in the line.")
        } else {
            station.closed_ducts.retain(|shut| shut != &valve.vent);
            if arc_live && network::set_duct(&mut progress, &script, &valve.vent, true) {
                format!(
                    "The {department} duct valve opens. Pressure surges back up the line, and something at the far end takes hold of it."
                )
            } else {
                format!("The {department} duct valve opens. Air moves again.")
            }
        };
        radio.push(feedback(line));
    }
}

/// Pours held chemistry into a duct. Pours only: a spray at a valve is just a
/// wet valve.
#[allow(clippy::too_many_arguments)]
pub(super) fn inject(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    db: Option<Res<ChemDb>>,
    script: Res<Script>,
    areas: Option<Res<WalkableAreas>>,
    mut valves: Query<(&DuctValve, &Transform, &mut Duct)>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    solids: Query<(Entity, &Transform, &Solid)>,
    walls: Query<(&Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    bloods: Query<&Bloodstream, With<Chemist>>,
    crew: Query<(&CrewMember, &Transform, &Body)>,
    mut suspicion: Option<ResMut<crate::antagonist::SecuritySuspicion>>,
    mut radio: ResMut<RadioLog>,
    smoke: crate::air::SmokeSight,
) {
    let Some(db) = db.as_deref() else {
        requests.clear();
        return;
    };
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        if request.spray_payload.is_some() {
            continue;
        }
        let Ok((valve, at, mut duct)) = valves.get_mut(target) else {
            continue;
        };
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(item) = item_in_hand(player, request.hand, &inventory) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        if !matches!(
            kind,
            ContainerKind::Beaker | ContainerKind::LargeBeaker | ContainerKind::Bottle
        ) {
            continue;
        }
        if console::valid_action(
            request.client_id,
            target,
            at.translation,
            &chemists,
            &actors,
            &solids,
            kind.reach(),
        )
        .is_none()
        {
            continue;
        }
        let department = department_name(&valve.vent);
        if !valve.open {
            radio.push(feedback(format!(
                "The {department} duct is shut. Nothing goes in."
            )));
            continue;
        }
        let (dose, _) = container.mutate(db, |solution| solution.split(kind.application_dose()));
        if dose.is_empty() {
            continue;
        }
        let Ok((pourer, _)) = actors.get(player) else {
            continue;
        };
        let concealment = bloods
            .get(player)
            .map_or(0.0, |blood| blood.0.concealment());
        let standing = crew
            .iter()
            .filter(|(_, _, body)| !body.0.collapsed)
            .map(|(member, at, _)| (member, at.translation));
        let witness = crew_sighting(
            pourer.translation,
            crate::utility_ai::concealed_sight_range(concealment, 1.0),
            standing,
            &walls,
            smoke.get(),
        );
        let owner = witness.as_ref().map(|_| player);
        if let Some(witness) = &witness {
            let harmful = crate::chem_world::assess_exposure(
                &dose,
                chem_sim::Route::Inhaled,
                &Body::default(),
                &Bloodstream::default(),
                db,
            )
            .harmful;
            if harmful {
                if let Some(suspicion) = suspicion.as_deref_mut() {
                    crate::antagonist::nudge_suspicion(suspicion, WITNESSED_SUSPICION);
                }
                let place = where_seen(areas.as_deref(), pourer.translation);
                radio.push(witness_report(
                    witness,
                    fill(&script.witness.duct_tamper, &[("where", &place)]),
                ));
            }
        }
        match duct.0.as_mut() {
            Some(flight) => {
                let mut dose = dose;
                let volume = dose.total_volume();
                dose.transfer_to(&mut flight.dose, volume);
                flight.owner = flight.owner.or(owner);
            }
            None => {
                duct.0 = Some(InFlight {
                    dose,
                    owner,
                    left: TRAVEL_SECONDS,
                });
            }
        }
        radio.push(feedback(format!(
            "It drains into the {department} duct with a hollow gurgle."
        )));
    }
}

/// Releases a dose at its vent once it has run the length of the duct.
pub(super) fn flow(
    mut commands: Commands,
    time: Res<Time>,
    spots: Res<CrisisSpots>,
    mut valves: Query<(&DuctValve, &mut Duct)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.25);
    for (valve, mut duct) in &mut valves {
        let Some(flight) = duct.0.as_mut() else {
            continue;
        };
        flight.left -= dt;
        if flight.left > 0.0 {
            continue;
        }
        let Some(flight) = duct.0.take() else {
            continue;
        };
        let Some(vent) = spots.get(&valve.vent) else {
            continue;
        };
        // Out of the grille itself: the air knows where the walls are, and the
        // vent's own draught blows the dose into the room.
        let origin = attacks::emitter(vent) + vent.rotation * Vec3::Z * OUT_OF_GRILLE;
        let Some(cloud) = crate::hazards::spawn_smoke(
            &mut commands,
            crate::hazards::SmokeKind::Duct,
            DUCT_FOOTPRINT,
            flight.dose,
            flight.owner,
            origin,
        ) else {
            continue;
        };
        commands.entity(cloud).insert(VentSmoke {
            vent: valve.vent.clone(),
        });
        if let Some(sounds) = sounds.as_deref_mut() {
            sounds.write(EmitWorldSfx::new(Sfx::HazardSmoke, attacks::emitter(vent)));
        }
    }
}

/// Crew who see a vent cough out a duct's dose say so, once per cloud, for as
/// long as it hangs there.
#[allow(clippy::too_many_arguments)]
pub(super) fn report(
    mut commands: Commands,
    time: Res<Time>,
    script: Res<Script>,
    clouds: Query<(Entity, &Transform, &VentSmoke)>,
    crew: Query<(&CrewMember, &Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
    mut clock: Local<f32>,
    mut sightings: crate::arc::discovery::Sightings,
) {
    *clock -= time.delta_secs();
    if *clock > 0.0 {
        return;
    }
    *clock = SIGHTING_SECONDS;
    for (cloud, at, smoke) in &clouds {
        let standing = crew
            .iter()
            .filter(|(_, _, body)| !body.0.collapsed)
            .map(|(member, at, _)| (member, at.translation));
        let Some(witness) = crew_sighting(at.translation, SIGHT_METRES, standing, &solids, None)
        else {
            continue;
        };
        let text = fill(
            &script.witness.duct_smoke,
            &[("where", &console::fixture_room(&smoke.vent))],
        );
        radio.push(sightings.report(
            AntagId::Ai,
            &witness,
            at.translation,
            text,
            crate::arc::discovery::WitnessFollowup::RadioOnly,
        ));
        commands.entity(cloud).remove::<VentSmoke>();
    }
}
