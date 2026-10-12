//! What the station's people make of the smoke in it. Authority only.
//!
//! Smoke is judged by what it would do to a body, never by being smoke:
//! oxygen drifting through Botany or a haze of something soothing is weather,
//! and nobody coughs, flees or calls it in. Harmful smoke is a hazard like any
//! other:
//!
//! - walkers steer around the thick of it (`npc_motion`'s smoke list);
//! - whoever can see it remembers a `Hazard`, which is what gets it reported
//!   by word of mouth and leaves people shaken;
//! - the first crew member to see a cloud outside Chemistry radios it in,
//!   vaguely: a room, a symptom, never a compound;
//! - anyone breathing it coughs, which is how a gassed room sounds.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{cell_centre, AirSim, AirTuning};
use crate::arc::discovery::{crew_sighting, report as witness_report, where_seen, SIGHT_METRES};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::chem_world::{ChemicalExposure, ExposureSource};
use crate::crew::CrewMember;
use crate::hazards::{SmokeCloud, SmokeKind, SmokePayload};
use crate::lab::{Solid, WalkableAreas};
use crate::radio::RadioLog;
use crate::utility_ai::{Stimulus, StimulusKind};

/// How often the air is read, seconds.
const READ_SECONDS: f32 = 0.5;
/// How often one cloud is perceived again while it stays thick, seconds.
const NOTICE_SECONDS: f32 = 3.0;
/// Cells per side of one avoidance block.
const BLOCK: usize = 4;
/// Most avoidance discs at once; the thickest win.
const MAX_DISCS: usize = 64;
/// How long a cough outlasts the last harmful breath, seconds.
const COUGH_SECONDS: f32 = 4.0;

/// What a first sighting sounds like on the radio. `{where}` is a room.
const SIGHTED: [&str; 3] = [
    "There's smoke {where}. It stings.",
    "Something's fouling the air {where}. Eyes are watering.",
    "Smoke {where}. Smells wrong.",
];

/// Breathing harmful smoke. Replicated so every peer hears the cough.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Coughing;

/// When the cough stops. Host only.
#[derive(Component)]
struct CoughUntil(f32);

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (read_the_air.run_if(resource_exists::<AirSim>), cough)
            .run_if(crate::net::is_authority)
            .run_if(in_state(crate::AppState::Playing)),
    );
}

/// Whether breathing this would do an ordinary person harm.
pub(crate) fn harmful(payload: &chem_sim::Solution, db: &ChemDb) -> bool {
    if payload.is_empty() {
        return false;
    }
    let verdict = crate::chem_world::assess_exposure(
        payload,
        chem_sim::Route::Inhaled,
        &Body::default(),
        &Bloodstream::default(),
        db,
    );
    verdict.harmful || verdict.illicit
}

/// An avoidance disc: centre on the deck floor, radius, units/m².
type Disc = (Vec3, f32, f32);

/// Thick harmful smoke as avoidance discs `(centre on the deck floor, radius)`,
/// thickest first, and each plume's thickest point `(units/m², where)`.
fn thick_smoke(
    sim: &AirSim,
    plumes: &[(Entity, air_sim::PlumeId)],
    threshold: f32,
) -> (Vec<Disc>, HashMap<Entity, (f32, Vec3)>) {
    let air = &sim.air;
    let cell = air.params().cell;
    let area = cell * cell;
    let mut blocks: HashMap<(usize, usize, usize), f32> = HashMap::new();
    let mut peaks: HashMap<Entity, (f32, Vec3)> = HashMap::new();
    for &(entity, id) in plumes {
        for (deck, layer) in air.layers().iter().enumerate() {
            let Some((amount, rect)) = air.field(id, deck) else {
                continue;
            };
            let spec = layer.spec();
            let mut own: HashMap<(usize, usize), f32> = HashMap::new();
            for y in rect.y0..rect.y1 {
                for x in rect.x0..rect.x1 {
                    let density = amount[y * spec.width + x] / area;
                    if density <= 0.0 {
                        continue;
                    }
                    let block = own.entry((x / BLOCK, y / BLOCK)).or_default();
                    *block = block.max(density);
                    if peaks.get(&entity).is_none_or(|(peak, _)| density > *peak) {
                        let at = cell_centre(spec, cell, x, y);
                        peaks.insert(entity, (density, Vec3::new(at.x, spec.floor, at.y)));
                    }
                }
            }
            for ((bx, by), density) in own {
                *blocks.entry((deck, bx, by)).or_default() += density;
            }
        }
    }
    let radius = BLOCK as f32 * cell * std::f32::consts::FRAC_1_SQRT_2;
    let mut discs: Vec<Disc> = blocks
        .into_iter()
        .filter(|(_, density)| *density >= threshold)
        .map(|((deck, bx, by), density)| {
            let spec = air.layers()[deck].spec();
            let middle = (BLOCK as f32 - 1.0) * 0.5;
            let at = cell_centre(spec, cell, 0, 0)
                + Vec2::new(
                    bx as f32 * BLOCK as f32 + middle,
                    by as f32 * BLOCK as f32 + middle,
                ) * cell;
            (Vec3::new(at.x, spec.floor, at.y), radius, density)
        })
        .collect();
    discs.sort_by(|a, b| b.2.total_cmp(&a.2));
    discs.truncate(MAX_DISCS);
    (discs, peaks)
}

/// Kinds whose source already has its own witness line.
fn speaks_for_itself(kind: SmokeKind) -> bool {
    matches!(
        kind,
        SmokeKind::Duct | SmokeKind::Siege | SmokeKind::Obscurant
    )
}

fn in_chemistry(areas: Option<&WalkableAreas>, at: Vec3) -> bool {
    areas
        .and_then(|areas| areas.room_at(at))
        .is_some_and(|room| crate::lab::ROOMS.iter().any(|r| r.name == room))
}

#[allow(clippy::too_many_arguments)]
fn read_the_air(
    time: Res<Time>,
    mut clock: Local<f32>,
    mut noticed: Local<HashMap<Entity, f32>>,
    mut reported: Local<HashSet<Entity>>,
    sim: Res<AirSim>,
    tuning: Res<AirTuning>,
    db: Option<Res<ChemDb>>,
    areas: Option<Res<WalkableAreas>>,
    clouds: Query<(Entity, &SmokeCloud, &SmokePayload)>,
    crew: Query<(&CrewMember, &Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    motion: Option<ResMut<crate::npc_motion::NpcMotion>>,
    mut stimuli: MessageWriter<Stimulus>,
    radio: Option<ResMut<RadioLog>>,
) {
    *clock -= time.delta_secs();
    if *clock > 0.0 {
        return;
    }
    *clock = READ_SECONDS;
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    noticed.retain(|cloud, _| clouds.contains(*cloud));
    reported.retain(|cloud| clouds.contains(*cloud));

    let plumes: Vec<(Entity, air_sim::PlumeId)> = clouds
        .iter()
        .filter(|(_, _, payload)| harmful(&payload.0, &db))
        .filter_map(|(entity, ..)| Some((entity, sim.plume_of(entity)?)))
        .collect();
    let threshold = tuning.smoke.avoid_density;
    let (discs, peaks) = thick_smoke(&sim, &plumes, threshold);
    if let Some(mut motion) = motion {
        motion.set_smoke(discs.iter().map(|&(at, r, _)| (at, r)).collect());
    }

    let mut radio = radio;
    for (entity, (peak, at)) in peaks {
        if peak < threshold || noticed.get(&entity).is_some_and(|due| now < *due) {
            continue;
        }
        noticed.insert(entity, now + NOTICE_SECONDS);
        stimuli.write(
            Stimulus::new(StimulusKind::Hazard, at).with_strength(peak / tuning.smoke.full_density),
        );
        let Ok((_, cloud, _)) = clouds.get(entity) else {
            continue;
        };
        if reported.contains(&entity)
            || speaks_for_itself(cloud.kind)
            || in_chemistry(areas.as_deref(), at)
        {
            continue;
        }
        let standing = crew
            .iter()
            .filter(|(_, _, body)| !body.0.collapsed)
            .map(|(member, at, _)| (member, at.translation));
        let Some(witness) = crew_sighting(at, SIGHT_METRES, standing, &solids, None) else {
            continue;
        };
        reported.insert(entity);
        if let Some(radio) = radio.as_deref_mut() {
            let line = SIGHTED[entity.to_bits() as usize % SIGHTED.len()]
                .replace("{where}", &where_seen(areas.as_deref(), at));
            radio.push(witness_report(&witness, line).negative());
        }
    }
}

/// Crew breathing harmful smoke cough until a few seconds after the last
/// breath of it.
fn cough(
    mut commands: Commands,
    time: Res<Time>,
    mut exposures: MessageReader<ChemicalExposure>,
    crew: Query<Has<Coughing>, With<CrewMember>>,
    mut coughing: Query<(Entity, &CoughUntil)>,
) {
    let now = time.elapsed_secs();
    for exposure in exposures.read() {
        // Lungs do not care who let it out.
        if exposure.source != ExposureSource::Smoke || !(exposure.harmful || exposure.illicit) {
            continue;
        }
        let Ok(already) = crew.get(exposure.target) else {
            continue;
        };
        let mut target = commands.entity(exposure.target);
        target.insert(CoughUntil(now + COUGH_SECONDS));
        if !already {
            target.insert(Coughing);
        }
    }
    for (entity, until) in &mut coughing {
        if now >= until.0 {
            commands.entity(entity).remove::<(Coughing, CoughUntil)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_thick_smoke_is_avoided_and_it_centres_on_the_cloud() {
        let mut app = App::new();
        super::super::open_floor(&mut app);
        let mut sim = app.world_mut().resource_mut::<AirSim>();
        let id = sim.air.plume([4.0, 1.0, -3.0], 40.0, 0.0, 1.0);
        for _ in 0..40 {
            sim.air.step();
        }
        let sim = app.world().resource::<AirSim>();
        let cloud = Entity::from_raw_u32(7).unwrap();
        let (discs, peaks) = thick_smoke(sim, &[(cloud, id)], 0.3);
        assert!(!discs.is_empty(), "a fresh 40u release is thick");
        let (density, at) = peaks[&cloud];
        assert!(density >= 0.3);
        assert!(at.distance(Vec3::new(4.0, 0.0, -3.0)) < 1.0, "{at}");
        assert!(
            discs.iter().all(|(at, _, _)| at.y == 0.0),
            "discs sit on the floor"
        );

        let (none, _) = thick_smoke(sim, &[(cloud, id)], 1.0e6);
        assert!(none.is_empty(), "nothing is that thick");
    }

    #[test]
    fn the_smoke_reading_schedule_builds_without_query_conflicts() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<Stimulus>()
            .add_message::<ChemicalExposure>()
            .add_systems(Update, (read_the_air, cough).chain());
        super::super::open_floor(&mut app);
        app.update();
    }

    #[test]
    fn oxygen_is_weather_and_acid_is_not() {
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let dose = |key: &str| {
            let mut s = chem_sim::Solution::unbounded();
            let _ = s.add(db.reagents.id_of(key).unwrap(), chem_sim::Units::whole(10));
            s
        };
        assert!(!harmful(&dose("oxygen"), &db));
        assert!(harmful(&dose("sulphuric_acid"), &db));
        assert!(
            !harmful(&chem_sim::Solution::unbounded(), &db),
            "an obscurant"
        );
    }
}
