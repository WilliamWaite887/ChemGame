//! The station's air, and the smoke that rides it.
//!
//! `air_sim` does the physics; this module feeds it the station. On every peer
//! it rasterizes the map into one grid per deck (walls, doors, stairs), keeps
//! doors and the Air Net's vents and scrubbers in step, registers each
//! replicated `SmokeCloud` as a plume and steps the air. Clients run the same
//! simulation from the same replicated inputs, so smoke costs no bandwidth;
//! dosing and despawning stay with the authority (`hazards::expose_to_smoke`),
//! and a client follows the authority's totals through the replicated payload.

mod atmos;
pub mod filters;
mod threat;
pub mod volume;

pub use filters::Residue;
pub use threat::Coughing;

use std::collections::HashMap;

use air_sim::{Air, LayerSpec, Params, PlumeId, Vent, VentKind};
use bevy::prelude::*;
use bevy_common_assets::ron::RonAssetPlugin;
use serde::Deserialize;

use crate::door::Door;
use crate::hazards::{SmokeCloud, SmokeKind, SmokePayload};
use crate::lab::{CrisisSpots, FloorProfile, MapReady, Region, Solid, WalkableAreas};
use crate::net::is_authority;
use crate::rogue_ai::DuctValve;
use crate::stagecraft::BlastCue;
use crate::AppState;

/// Floor and ceiling of each deck: the station, then the maintenance tunnels.
const DECKS: [(f32, f32); 2] = [(0.0, 3.2), (-3.6, -0.4)];

/// Supply vents and scrubbers are authored `CrisisSpots` with these prefixes.
const VENT_PREFIX: &str = "ai.vent.";
const SCRUBBER_PREFIX: &str = "air.scrubber.";

pub struct AirPlugin;

impl Plugin for AirPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(RonAssetPlugin::<AirTuning>::new(&["air.ron"]))
            .add_systems(Startup, start_loading_tuning)
            .add_systems(OnExit(AppState::Playing), forget_the_air)
            .add_systems(
                Update,
                (
                    finish_loading_tuning.run_if(not(resource_exists::<AirTuning>)),
                    build_air
                        .run_if(resource_exists::<MapReady>)
                        .run_if(resource_exists::<AirTuning>),
                    (
                        sync_doors,
                        sync_vents,
                        track_plumes,
                        follow_payloads.run_if(not(is_authority)),
                        feel_blasts,
                        step_air,
                    )
                        .chain()
                        .run_if(resource_exists::<AirSim>),
                )
                    .chain()
                    .run_if(in_state(AppState::Playing)),
            );
        volume::register(app);
        threat::register(app);
        filters::register(app);
        atmos::register(app);
    }
}

/// `assets/data/station.air.ron`.
#[derive(Asset, Resource, TypePath, Deserialize, Clone, Debug)]
pub struct AirTuning {
    pub sim: Params,
    pub smoke: SmokeTuning,
    pub filters: filters::FilterTuning,
    pub atmos: atmos::LeakTuning,
}

/// How releases enter the air and how breathing it doses a body.
#[derive(Deserialize, Clone, Debug)]
pub struct SmokeTuning {
    /// Units inhaled per beat per unit/m² of smoke at the body.
    pub breath: f32,
    /// Doses below this are not taken at all.
    pub min_dose: f32,
    /// A plume that has finished emitting is gone below this many units.
    pub spent_below: f32,
    pub reaction_seconds: f32,
    pub projector_seconds: f32,
    pub duct_seconds: f32,
    pub siege_seconds: f32,
    /// Smoke units in a chemistry-free obscurant charge.
    pub obscurant_units: f32,
    pub obscurant_seconds: f32,
    /// Units/m² at which the volume renders fully thick.
    pub full_density: f32,
    /// Units/m² of harmful smoke crew walk around and notice.
    pub avoid_density: f32,
}

impl AirTuning {
    /// The shipped tuning, for tests.
    #[cfg(test)]
    pub(crate) fn shipped() -> Self {
        ron::from_str(include_str!("../../assets/data/station.air.ron"))
            .expect("station.air.ron should parse")
    }

    fn emit_seconds(&self, kind: SmokeKind) -> f32 {
        let smoke = &self.smoke;
        match kind {
            SmokeKind::Reaction => smoke.reaction_seconds,
            SmokeKind::Spill { seconds } => seconds,
            SmokeKind::Projector => smoke.projector_seconds,
            SmokeKind::Duct => smoke.duct_seconds,
            SmokeKind::Siege => smoke.siege_seconds,
            SmokeKind::Obscurant => smoke.obscurant_seconds,
            SmokeKind::Haze { seconds, .. } => seconds,
        }
    }
}

#[derive(Resource)]
struct PendingTuning(Handle<AirTuning>);

fn start_loading_tuning(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(PendingTuning(assets.load("data/station.air.ron")));
}

fn finish_loading_tuning(
    mut commands: Commands,
    pending: Option<Res<PendingTuning>>,
    tunings: Res<Assets<AirTuning>>,
) {
    let Some(tuning) = pending.and_then(|handle| tunings.get(&handle.0)) else {
        return;
    };
    if let Err(problem) = tuning.sim.validate() {
        panic!("station.air.ron: {problem}");
    }
    commands.insert_resource(tuning.clone());
}

/// The station's air on this peer.
#[derive(Resource)]
pub struct AirSim {
    pub air: Air,
    /// The cells each doorway's door seals, by `bridge_id`.
    doors: HashMap<String, Vec<(usize, usize, usize)>>,
    /// Which plume each live `SmokeCloud` is.
    plumes: HashMap<Entity, PlumeId>,
    /// The spot id of each vent, in the order `set_vents` was last given them.
    vent_ids: Vec<(String, VentKind)>,
}

impl AirSim {
    /// Rasterizes the station: air wherever a body can stand, walls wherever a
    /// static solid stands full height, decks joined where stairs meet.
    ///
    /// `solids` are `(centre, half_extents)`. A cell is a wall on a deck when
    /// the solids standing in it close that deck from 0.5 m to 2.5 m: that
    /// catches walls and glass, and skips machines, counters, ceilings and the
    /// door leaves (doors are handled by `bridge_id` instead). A solid counts
    /// in every cell it overlaps at all, so a 0.25 m wall can never leak.
    pub fn build(params: Params, regions: &[Region], solids: &[(Vec3, Vec3)]) -> Self {
        let cell = params.cell;
        let deck_of = |floor: f32| {
            if floor > (DECKS[0].0 + DECKS[1].0) * 0.5 {
                0
            } else {
                1
            }
        };
        let floor_at = |region: &Region, x: f32, z: f32| {
            region
                .floor
                .height_at(region.open_bounds, Vec3::new(x, 0.0, z))
        };

        // The extent of each deck, stairs counted on both.
        let mut extents: [Option<[f32; 4]>; 2] = [None, None];
        for region in regions {
            let b = region.open_bounds;
            if b.min_x >= b.max_x || b.min_z >= b.max_z {
                continue;
            }
            let low = deck_of(floor_at(region, b.min_x, b.min_z));
            let high = deck_of(floor_at(region, b.max_x, b.max_z));
            for extent in &mut extents[low.min(high)..=low.max(high)] {
                let e = extent.get_or_insert([b.min_x, b.max_x, b.min_z, b.max_z]);
                *e = [
                    e[0].min(b.min_x),
                    e[1].max(b.max_x),
                    e[2].min(b.min_z),
                    e[3].max(b.max_z),
                ];
            }
        }
        let specs = DECKS
            .iter()
            .zip(extents)
            .map(|(&(floor, ceiling), extent)| {
                let [x0, x1, z0, z1] = extent.unwrap_or([0.0; 4]);
                // Two cells of padding, aligned to the cell grid so every
                // deck maps a world position to the same fractional cell.
                let origin = [
                    ((x0 / cell).floor() - 2.0) * cell,
                    ((z0 / cell).floor() - 2.0) * cell,
                ];
                LayerSpec {
                    origin,
                    width: ((x1 - origin[0]) / cell).ceil() as usize + 3,
                    height: ((z1 - origin[1]) / cell).ceil() as usize + 3,
                    floor,
                    ceiling,
                }
            })
            .collect::<Vec<_>>();
        let mut air = Air::new(params, specs.clone())
            .expect("station.air.ron is validated before the air is built");

        let mut doors: HashMap<String, Vec<(usize, usize, usize)>> = HashMap::new();
        let mut stairs = Vec::new();
        for region in regions {
            let b = region.open_bounds;
            for (deck, spec) in specs.iter().enumerate() {
                let to_cell = |v: f32, origin: f32| (v - origin) / cell - 0.5;
                let x0 = to_cell(b.min_x, spec.origin[0]).ceil().max(0.0) as usize;
                let x1 = to_cell(b.max_x, spec.origin[0]).floor();
                let y0 = to_cell(b.min_z, spec.origin[1]).ceil().max(0.0) as usize;
                let y1 = to_cell(b.max_z, spec.origin[1]).floor();
                if x1 < 0.0 || y1 < 0.0 {
                    continue;
                }
                for y in y0..=(y1 as usize).min(spec.height - 1) {
                    for x in x0..=(x1 as usize).min(spec.width - 1) {
                        let centre = cell_centre(spec, cell, x, y);
                        if deck_of(floor_at(region, centre.x, centre.y)) != deck {
                            continue;
                        }
                        air.set_open(deck, x, y, true);
                        if let Some(bridge) = &region.bridge_id {
                            doors.entry(bridge.clone()).or_default().push((deck, x, y));
                        }
                        if !matches!(region.floor, FloorProfile::Flat(_)) {
                            stairs.push((deck, x, y));
                        }
                    }
                }
            }
        }

        // What each cell has standing in it between waist and head height. A
        // wall is often several brushes stacked (a sill, a pane, a header), so
        // a cell is walled off when the solids in it *together* close that
        // band, and stays air when there is a gap, like a hatch over a counter.
        let mut stacks: HashMap<(usize, usize, usize), Vec<(f32, f32)>> = HashMap::new();
        for &(centre, half) in solids {
            let (low, high) = (centre - half, centre + half);
            for (deck, spec) in specs.iter().enumerate() {
                let band = (spec.floor + 0.5, spec.floor + 2.5);
                if high.y <= band.0 || low.y >= band.1 {
                    continue;
                }
                let x0 = ((low.x - spec.origin[0]) / cell).floor().max(0.0) as usize;
                let x1 =
                    (((high.x - spec.origin[0]) / cell).ceil().max(0.0) as usize).min(spec.width);
                let y0 = ((low.z - spec.origin[1]) / cell).floor().max(0.0) as usize;
                let y1 =
                    (((high.z - spec.origin[1]) / cell).ceil().max(0.0) as usize).min(spec.height);
                for y in y0..y1 {
                    for x in x0..x1 {
                        stacks
                            .entry((deck, x, y))
                            .or_default()
                            .push((low.y, high.y));
                    }
                }
            }
        }
        for ((deck, x, y), mut spans) in stacks {
            let (floor, mut reached) = (specs[deck].floor, specs[deck].floor + 0.5);
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (low, high) in spans {
                if low > reached + 0.01 {
                    break;
                }
                reached = reached.max(high);
            }
            if reached >= floor + 2.5 {
                air.set_open(deck, x, y, false);
            }
        }

        let open =
            |air: &Air, &(deck, x, y): &(usize, usize, usize)| air.layers()[deck].is_open(x, y);
        // A door only ever toggles cells that are air with it open: never a
        // wall cell beside the frame.
        for cells in doors.values_mut() {
            cells.retain(|c| open(&air, c));
        }
        stairs.retain(|c| open(&air, c));
        let world = |&(deck, x, y): &(usize, usize, usize)| cell_centre(&specs[deck], cell, x, y);
        for upper in stairs.iter().filter(|s| s.0 == 0) {
            for lower in stairs.iter().filter(|s| s.0 == 1) {
                let gap = (world(upper) - world(lower)).abs();
                let neighbours = (gap.x - cell).abs() < 0.01 && gap.y < 0.01
                    || gap.x < 0.01 && (gap.y - cell).abs() < 0.01;
                if neighbours {
                    air.add_portal(*upper, *lower);
                }
            }
        }

        Self {
            air,
            doors,
            plumes: HashMap::new(),
            vent_ids: Vec::new(),
        }
    }

    /// Whether the smoke between two points is too thick to see through at
    /// eye height. Mirrors `smoke_volume.wgsl`, so what crew and cameras
    /// cannot see through is what the player cannot either: thickness is
    /// units/m² over `full_density`, the layer hangs from the ceiling and
    /// banks down as it thickens, and light fades at `EXTINCTION` per metre.
    /// Only smoke on `from`'s deck counts; walls answer the rest.
    pub fn hides(&self, smoke: &SmokeTuning, from: Vec3, to: Vec3) -> bool {
        /// From the shader: light lost per metre at full thickness, and the
        /// depth past which under a tenth gets through.
        const EXTINCTION: f32 = 1.6;
        const HIDDEN_DEPTH: f32 = 2.3;
        const EYE: f32 = 1.6;
        const STEP: f32 = 0.25;
        let air = &self.air;
        if air.is_idle() {
            return false;
        }
        let Some(deck) = air.layer_at(from.y) else {
            return false;
        };
        let spec = air.layers()[deck].spec();
        let (floor, ceiling) = (spec.floor, spec.ceiling);
        let flat = Vec2::new(to.x - from.x, to.z - from.z);
        let steps = (flat.length() / STEP).ceil().max(1.0) as usize;
        let step = flat.length() / steps as f32;
        let mut depth = 0.0;
        for i in 0..steps {
            let t = (i as f32 + 0.5) / steps as f32;
            let at = [from.x + flat.x * t, floor + EYE, from.z + flat.y * t];
            let a = (air.total_concentration(at) / smoke.full_density).min(1.0);
            if a <= 0.002 {
                continue;
            }
            let bottom = (ceiling - 1.0) + (floor - (ceiling - 1.0)) * a.sqrt();
            let layer = smoothstep(bottom - 0.35, bottom + 0.35, floor + EYE);
            depth += EXTINCTION * a * layer * step;
            if depth > HIDDEN_DEPTH {
                return true;
            }
        }
        false
    }

    /// The scrubber at `index` in the last `set_vents` list.
    pub fn vent_id(&self, index: usize) -> Option<&str> {
        self.vent_ids
            .get(index)
            .filter(|(_, kind)| *kind == VentKind::Scrubber)
            .map(|(id, _)| id.as_str())
    }

    /// The plume a `SmokeCloud` entity is, once registered.
    pub fn plume_of(&self, cloud: Entity) -> Option<PlumeId> {
        self.plumes.get(&cloud).copied()
    }
}

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Whether smoke hides `to` from `from`, for callers that may run without air.
pub fn smoke_hides(air: Option<(&AirSim, &AirTuning)>, from: Vec3, to: Vec3) -> bool {
    air.is_some_and(|(sim, tuning)| sim.hides(&tuning.smoke, from, to))
}

/// The air and its tuning, when both exist: what a sight check needs.
#[derive(bevy::ecs::system::SystemParam)]
pub struct SmokeSight<'w> {
    sim: Option<Res<'w, AirSim>>,
    tuning: Option<Res<'w, AirTuning>>,
}

impl SmokeSight<'_> {
    pub fn get(&self) -> Option<(&AirSim, &AirTuning)> {
        self.sim.as_deref().zip(self.tuning.as_deref())
    }

    pub fn hides(&self, from: Vec3, to: Vec3) -> bool {
        smoke_hides(self.get(), from, to)
    }
}

/// World `(x, z)` of a cell's centre.
fn cell_centre(spec: &LayerSpec, cell: f32, x: usize, y: usize) -> Vec2 {
    Vec2::new(
        spec.origin[0] + (x as f32 + 0.5) * cell,
        spec.origin[1] + (y as f32 + 0.5) * cell,
    )
}

/// The department a vent, scrubber or duct belongs to: `ai.vent.medical`,
/// `air.scrubber.medical` and `duct.medical` all say "medical". Matches
/// `rogue_ai::network::department_of`'s reading of the same ids.
fn department(id: &str) -> &str {
    let name = id.rsplit('.').next().unwrap_or(id);
    name.split('_').next().unwrap_or(name)
}

/// Builds the air when the map is ready, and rebuilds it if the map reloads.
fn build_air(
    mut commands: Commands,
    ready: Res<MapReady>,
    existing: Option<Res<AirSim>>,
    tuning: Res<AirTuning>,
    areas: Res<WalkableAreas>,
    solids: Query<(&GlobalTransform, &Solid), Without<Door>>,
) {
    if existing.is_some() && !ready.is_added() {
        return;
    }
    let solids: Vec<_> = solids
        .iter()
        .map(|(at, solid)| (at.translation(), solid.half_extents))
        .collect();
    commands.insert_resource(AirSim::build(tuning.sim.clone(), areas.regions(), &solids));
}

fn forget_the_air(mut commands: Commands) {
    commands.remove_resource::<AirSim>();
}

fn sync_doors(mut sim: ResMut<AirSim>, doors: Query<Ref<Door>>) {
    let rebuilt = sim.is_added();
    let AirSim {
        air, doors: cells, ..
    } = &mut *sim;
    for door in &doors {
        if !(rebuilt || door.is_changed()) {
            continue;
        }
        for &(deck, x, y) in cells.get(&door.bridge_id).into_iter().flatten() {
            air.set_open(deck, x, y, door.open);
        }
    }
}

/// Supply vents blow and scrubbers draw while their department's duct is open.
/// Departments without a duct (Chemistry, the Bridge) are always on. A
/// scrubber with a fouled filter draws nothing.
fn sync_vents(
    mut sim: ResMut<AirSim>,
    spots: Res<CrisisSpots>,
    valves: Query<Ref<DuctValve>>,
    scrubbers: Query<Ref<filters::Scrubber>>,
) {
    if !sim.is_added()
        && !spots.is_changed()
        && !valves.iter().any(|v| v.is_changed())
        && !scrubbers.iter().any(|s| s.is_changed())
    {
        return;
    }
    let fouled: Vec<String> = scrubbers
        .iter()
        .filter(|scrubber| scrubber.fouled.is_some())
        .map(|scrubber| scrubber.id.clone())
        .collect();
    let shut: Vec<String> = valves
        .iter()
        .filter(|valve| !valve.open)
        .map(|valve| department(&valve.vent).to_string())
        .collect();
    let vents = [
        (VENT_PREFIX, VentKind::Supply),
        (SCRUBBER_PREFIX, VentKind::Scrubber),
    ]
    .into_iter()
    .flat_map(|(prefix, kind)| {
        spots
            .with_prefix(prefix)
            .into_iter()
            .map(move |(id, at)| (id, at, kind))
    })
    .collect::<Vec<_>>()
    .into_iter()
    .map(|(id, at, kind)| {
        let vent = Vent {
            at: at.translation.to_array(),
            kind,
            on: !shut.iter().any(|shut| shut == department(id))
                && !fouled.iter().any(|fouled| fouled == id),
        };
        ((id.to_string(), kind), vent)
    })
    .unzip::<_, _, Vec<_>, Vec<Vent>>();
    sim.vent_ids = vents.0;
    sim.air.set_vents(&vents.1);
}

/// Registers new clouds as plumes and drops the plumes of despawned ones.
pub(crate) fn track_plumes(
    mut sim: ResMut<AirSim>,
    tuning: Res<AirTuning>,
    clouds: Query<(Entity, &SmokeCloud, &SmokePayload, &Transform)>,
) {
    let AirSim { air, plumes, .. } = &mut *sim;
    plumes.retain(|&cloud, &mut id| {
        let alive = clouds.contains(cloud);
        if !alive {
            air.remove(id);
        }
        alive
    });
    for (entity, cloud, payload, at) in &clouds {
        if plumes.contains_key(&entity) {
            continue;
        }
        let amount = match cloud.kind {
            SmokeKind::Obscurant => tuning.smoke.obscurant_units,
            SmokeKind::Haze { units, .. } => units,
            _ => payload.0.total_volume().as_f32(),
        };
        let id = air.plume(
            at.translation.to_array(),
            amount,
            tuning.emit_seconds(cloud.kind),
            cloud.footprint,
        );
        plumes.insert(entity, id);
    }
}

/// A client does not simulate breathing, so it follows the authority's payload
/// total, which the authority settles every beat.
fn follow_payloads(
    mut sim: ResMut<AirSim>,
    clouds: Query<(Entity, &SmokeCloud, &SmokePayload), Changed<SmokePayload>>,
) {
    for (entity, cloud, payload) in &clouds {
        if cloud.kind == SmokeKind::Obscurant {
            continue;
        }
        if let Some(id) = sim.plume_of(entity) {
            sim.air.rescale(id, payload.0.total_volume().as_f32());
        }
    }
}

fn feel_blasts(mut sim: ResMut<AirSim>, mut cues: MessageReader<BlastCue>) {
    for cue in cues.read() {
        if cue.power.is_finite() && cue.power > 0.0 {
            let radius = chem_sim::body::blast_radius(cue.power).clamp(0.5, 8.0);
            sim.air.blast(cue.position.to_array(), radius, cue.power);
        }
    }
}

// ponytail: steps on the main schedule (about 1 ms per step at worst, see
// air_sim's perf test); move it onto AsyncComputeTaskPool if a profile ever
// shows it on the frame.
pub(super) fn step_air(time: Res<Time>, mut sim: ResMut<AirSim>) {
    sim.air.advance(time.delta_secs());
}

/// Steps the air directly, for tests whose `Time` barely moves.
#[cfg(test)]
pub(crate) fn run_for(world: &mut World, seconds: f32) {
    let mut sim = world.resource_mut::<AirSim>();
    let steps = (seconds * sim.air.params().step_hz).round() as usize;
    for _ in 0..steps {
        sim.air.step();
    }
}

/// An open floor 60 m across centred on the origin, with clouds registered as
/// they spawn: the air every hazards-style test app needs.
#[cfg(test)]
pub(crate) fn open_floor(app: &mut App) {
    let tuning = AirTuning::shipped();
    let mut areas = WalkableAreas::default();
    areas.push(
        crate::lab::Bounds {
            min_x: -30.0,
            max_x: 30.0,
            min_z: -30.0,
            max_z: 30.0,
        },
        Some("Floor".into()),
    );
    let sim = AirSim::build(tuning.sim.clone(), areas.regions(), &[]);
    app.insert_resource(tuning).insert_resource(sim);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lab::tb_map::{authored_solid_colliders, authored_walkable_areas};

    fn station() -> (AirSim, WalkableAreas) {
        let areas = authored_walkable_areas();
        let sim = AirSim::build(
            AirTuning::shipped().sim,
            areas.regions(),
            &authored_solid_colliders(),
        );
        (sim, areas)
    }

    fn open_at(air: &Air, at: Vec3) -> bool {
        air.cell_at(at.to_array())
            .is_some_and(|(deck, x, y)| air.layers()[deck].is_open(x, y))
    }

    #[test]
    fn every_room_has_air() {
        let (sim, areas) = station();
        let mut rooms: HashMap<&str, bool> = HashMap::new();
        for region in areas.regions() {
            let Some(room) = region.room.as_deref() else {
                continue;
            };
            let b = region.open_bounds;
            // A stair's air is split between the decks, so sample its whole
            // footprint at both heights.
            let has_air = (1..4).any(|i| {
                (1..4).any(|j| {
                    let x = b.min_x + (b.max_x - b.min_x) * i as f32 / 4.0;
                    let z = b.min_z + (b.max_z - b.min_z) * j as f32 / 4.0;
                    DECKS
                        .iter()
                        .any(|(floor, _)| open_at(&sim.air, Vec3::new(x, floor + 1.0, z)))
                })
            });
            *rooms.entry(room).or_default() |= has_air;
        }
        let airless: Vec<_> = rooms
            .iter()
            .filter(|(_, has)| !**has)
            .map(|(r, _)| *r)
            .collect();
        assert!(airless.is_empty(), "rooms with no air: {airless:?}");
    }

    /// The rooms whose air a room shares with all its doors shut.
    fn sealed_with(sim: &AirSim, areas: &WalkableAreas, at: Vec3) -> Vec<String> {
        let air = &sim.air;
        let spec = air.layers()[0].spec();
        let (_, sx, sy) = air.cell_at(at.to_array()).unwrap();
        let mut seen = vec![false; spec.width * spec.height];
        let mut stack = vec![(sx, sy)];
        let mut rooms = std::collections::BTreeSet::new();
        while let Some((x, y)) = stack.pop() {
            let i = y * spec.width + x;
            if seen[i] || !air.layers()[0].is_open(x, y) {
                continue;
            }
            seen[i] = true;
            let centre = cell_centre(spec, air.params().cell, x, y);
            if let Some(room) = areas.room_at(Vec3::new(centre.x, 0.0, centre.y)) {
                rooms.insert(room.to_string());
            }
            stack.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
        }
        rooms.into_iter().collect()
    }

    #[test]
    fn shut_doors_seal_every_department() {
        let (mut sim, areas) = station();
        let AirSim { air, doors, .. } = &mut sim;
        for &(deck, x, y) in doors.values().flatten() {
            air.set_open(deck, x, y, false);
        }
        // Only real openings join rooms: Medical's hatch into Shared Storage,
        // and the archways no door closes.
        for (at, expected) in [
            (
                Vec3::new(-26.3, 1.0, 3.5),
                &["Medical", "Shared Storage"][..],
            ),
            (Vec3::new(-96.0, 1.0, 4.0), &["Security"]),
            (Vec3::new(-88.0, 1.0, 23.0), &["Engineering"]),
            (Vec3::new(-73.0, 1.0, 41.0), &["Cargo"]),
            (Vec3::new(-35.0, 1.0, 27.0), &["Service"]),
            (Vec3::new(-3.0, 1.0, 28.0), &["Botany"]),
            (Vec3::new(-62.0, 1.0, 3.0), &["Bridge", "Bridge Operations"]),
            (Vec3::new(0.0, 1.0, -2.0), &["Lobby", "Mixing Hall"]),
        ] {
            assert_eq!(sealed_with(&sim, &areas, at), expected, "from {at}");
        }
    }

    #[test]
    fn the_decks_are_joined_at_the_stairs() {
        let (mut sim, _) = station();
        // Smoke released at the foot of the north stair reaches the ground deck.
        let id = sim.air.plume([-40.1, -2.6, -2.0], 20.0, 0.0, 1.0);
        for _ in 0..(60.0 * sim.air.params().step_hz) as usize {
            sim.air.step();
        }
        assert!(
            sim.air.field(id, 1).is_some(),
            "the release is in the tunnels"
        );
        assert!(sim.air.field(id, 0).is_some(), "and climbed the stairs");
    }

    #[test]
    fn every_department_vent_has_a_scrubber_in_open_air() {
        let (sim, _) = station();
        let spots = CrisisSpots::authored();
        let scrubbers = spots.with_prefix(SCRUBBER_PREFIX);
        for (vent, _) in spots.with_prefix(VENT_PREFIX) {
            assert!(
                scrubbers
                    .iter()
                    .any(|(id, _)| department(id) == department(vent)),
                "{vent} has no scrubber to draw against"
            );
        }
        for (id, at) in &scrubbers {
            let near_air = (-3..=3).any(|dx| {
                (-3..=3).any(|dz| {
                    open_at(
                        &sim.air,
                        at.translation + Vec3::new(dx as f32 * 0.5, 0.0, dz as f32 * 0.5),
                    )
                })
            });
            assert!(near_air, "{id} is walled in");
        }
    }

    #[test]
    fn thick_smoke_hides_and_thin_smoke_does_not() {
        let mut app = App::new();
        open_floor(&mut app);
        let smoke = AirTuning::shipped().smoke;
        let mut sim = app.world_mut().resource_mut::<AirSim>();
        let (a, b) = (Vec3::new(-4.0, 0.93, 0.0), Vec3::new(4.0, 0.93, 0.0));
        assert!(!sim.hides(&smoke, a, b), "clear air");

        let thick = sim.air.plume([0.0, 1.0, 0.0], 60.0, 0.0, 2.0);
        for _ in 0..20 {
            sim.air.step();
        }
        assert!(sim.hides(&smoke, a, b), "a thick cloud between them");
        assert!(
            !sim.hides(&smoke, a, Vec3::new(-4.0, 0.93, 6.0)),
            "a cloud off to one side"
        );

        sim.air.remove(thick);
        sim.air.plume([0.0, 1.0, 0.0], 3.0, 0.0, 2.0);
        for _ in 0..20 {
            sim.air.step();
        }
        assert!(!sim.hides(&smoke, a, b), "a thin haze overhead");
    }

    #[test]
    fn a_department_vent_and_its_duct_share_a_name() {
        assert_eq!(
            department("ai.vent.medical"),
            department("air.scrubber.medical")
        );
        assert_eq!(department("ai.vent.bridge_mid"), "bridge");
        assert_eq!(department("air.scrubber.chemistry_hood"), "chemistry");
    }

    #[test]
    fn the_air_schedule_builds_without_query_conflicts() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<BlastCue>()
            .add_systems(
                Update,
                (
                    sync_doors,
                    sync_vents,
                    track_plumes,
                    follow_payloads,
                    feel_blasts,
                    step_air,
                )
                    .chain(),
            );
        open_floor(&mut app);
        app.init_resource::<CrisisSpots>();
        app.update();
    }
}
