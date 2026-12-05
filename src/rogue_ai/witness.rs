//! Crew who notice JOYEUSE misbehaving, and the board lead they leave.
//!
//! Nothing about the AI is announced. A report goes out only when a crew
//! member can see the fixture doing it, says where vaguely and what it looked
//! like, and never what to do.

use bevy::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use super::*;
use crate::arc::discovery::{crew_sighting, WitnessFollowup, SIGHT_METRES};
use crate::body::Body;
use crate::crew::CrewMember;
use crate::lab::Solid;

/// The board's case line, carried on the core: what the station has been
/// told so far. `None` posts nothing.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiLead(pub Option<String>);

const SIGHTING_SECONDS: f32 = 0.5;

#[allow(clippy::too_many_arguments)]
pub(super) fn report(
    time: Res<Time>,
    campaign: Option<Res<Campaign>>,
    script: Res<Script>,
    spots: Res<CrisisSpots>,
    mut progress: ResMut<AiProgress>,
    crew: Query<(&CrewMember, &Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
    mut clock: Local<f32>,
    smoke: crate::air::SmokeSight,
    mut sightings: crate::arc::discovery::Sightings,
) {
    let Some(campaign) = campaign else { return };
    if !running(&campaign, &progress) || progress.isolated {
        return;
    }
    *clock -= time.delta_secs();
    if *clock > 0.0 {
        return;
    }
    *clock = SIGHTING_SECONDS;
    let standing = || {
        crew.iter()
            .filter(|(_, _, body)| !body.0.collapsed)
            .map(|(member, at, _)| (member, at.translation))
    };
    let lines = &script.witness;
    match progress.phase {
        AiPhase::Drift => {
            // One quiet tell, late in the drift, from someone at a terminal.
            let late = progress.drift_left < script.drift_seconds.0 * 0.5;
            if progress.drift_reported || !late {
                return;
            }
            for fixture in &script.fixtures {
                if !fixture.id.starts_with(TERMINALS) || fixture.id == LAB_TERMINAL {
                    continue;
                }
                let Some(at) = spots.get(&fixture.id).map(attacks::emitter) else {
                    continue;
                };
                let Some(witness) = crew_sighting(at, 4.0, standing(), &solids, smoke.get()) else {
                    continue;
                };
                let Some(line) = lines.drift.choose(&mut rand::rng()) else {
                    return;
                };
                let text = fill(line, &[("where", &console::fixture_room(&fixture.id))]);
                radio.push(sightings.report(
                    AntagId::Ai, &witness, at, text, WitnessFollowup::RadioOnly,
                ));
                progress.drift_reported = true;
                return;
            }
        }
        AiPhase::Rogue | AiPhase::Purge | AiPhase::Lockdown => {
            // The core first: the Bridge crew work beside it.
            if !progress.reported.iter().any(|spot| spot == CORE) {
                if let Some(at) = spots.get(CORE) {
                    // Its faces, not its middle: the core's own box would hide it.
                    let face = at.rotation * Vec3::Z * (presentation::CORE_HALF_EXTENTS.z + 0.2);
                    let witness = [at.translation + face, at.translation - face]
                        .into_iter()
                        .find_map(|point| {
                            crew_sighting(point, SIGHT_METRES, standing(), &solids, smoke.get())
                        });
                    if let Some(witness) = witness {
                        let core = lines.core.clone();
                        radio.push(
                            sightings
                                .report(
                                    AntagId::Ai,
                                    &witness,
                                    at.translation,
                                    core,
                                    WitnessFollowup::RadioOnly,
                                )
                                .urgent(),
                        );
                        progress.reported.push(CORE.into());
                        progress.discovered = true;
                        return;
                    }
                }
            }
            // At most one fixture report a tick, so a wave reads as a wave.
            let unreported: Vec<String> = progress
                .fixtures
                .iter()
                .filter(|fixture| fixture.live())
                .filter(|fixture| !progress.reported.contains(&fixture.spot))
                .map(|fixture| fixture.spot.clone())
                .collect();
            for spot in unreported {
                let (Some(role), Some(at)) = (DeviceRole::of_spot(&spot), spots.get(&spot)) else {
                    continue;
                };
                let Some(witness) = crew_sighting(
                    attacks::emitter(at),
                    SIGHT_METRES,
                    standing(),
                    &solids,
                    smoke.get(),
                ) else {
                    continue;
                };
                let line = match role {
                    DeviceRole::Terminal => &lines.terminal,
                    DeviceRole::Vent => &lines.vent,
                    DeviceRole::Camera => &lines.camera,
                    DeviceRole::AirHub => &lines.air_hub,
                    DeviceRole::CameraHub => &lines.camera_hub,
                    DeviceRole::Core => &lines.core,
                };
                let mut text = fill(line, &[("where", &console::fixture_room(&spot))]);
                let seen_at = attacks::emitter(at);
                let burned = role == DeviceRole::Terminal
                    && progress.fixture(&spot).is_some_and(|fixture| {
                        matches!(fixture.attack, AttackPhase::Recovery { .. })
                    });
                let followup = if burned {
                    text.push_str(" There's fresh scorch on the casing.");
                    WitnessFollowup::Sample
                } else {
                    WitnessFollowup::RadioOnly
                };
                radio.push(sightings.report(AntagId::Ai, &witness, seen_at, text, followup));
                progress.reported.push(spot);
                progress.discovered = true;
                return;
            }
        }
    }
}

/// Posts (or clears) the board lead on the core once someone has reported it.
pub(super) fn lead(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    script: Res<Script>,
    progress: Res<AiProgress>,
    mut cores: Query<(Entity, &AiDevice, Option<&mut AiLead>)>,
) {
    let wanted = (hostile(campaign.as_deref(), &progress) && progress.discovered).then(|| {
        fill(
            &script.lead,
            &[(
                "count",
                &progress
                    .reported
                    .iter()
                    .filter(|s| *s != CORE)
                    .count()
                    .to_string(),
            )],
        )
    });
    for (entity, device, lead) in &mut cores {
        if device.role != DeviceRole::Core {
            continue;
        }
        match lead {
            Some(mut lead) if lead.0 != wanted => lead.0 = wanted.clone(),
            Some(_) => {}
            None => {
                commands.entity(entity).insert(AiLead(wanted.clone()));
            }
        }
    }
}
