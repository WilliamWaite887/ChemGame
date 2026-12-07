//! Chemistry that has left the glassware.
//!
//! A spill is shared simulation state rather than a one-shot particle: it can
//! merge with another spill, dose somebody who walks through it, be cleaned,
//! ignite, and be seen by every connected player.  [`ChemicalExposure`] is
//! the matching audit trail for chemistry that reaches a body.  Body, smoke
//! and puddle systems all write the same record, so consent and station
//! consequences do not depend on which delivery mechanic happened to be used.

mod coat;
mod reactions;
pub use coat::ChemicalCoat;
use reactions::*;
use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Category, ReagentEffect, Route, Solution, StatusKind, Units, WorldEffect};
use serde::{Deserialize, Serialize};

use crate::audio::{emit_world_sfx, EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body, MetabolismClock};
use crate::chem_data::ChemDb;
use crate::crew::{CrewMember, CrewRoute};
use crate::net::is_authority;
use crate::orders::{Department, Order, OrderKind, Shift};
use crate::player::Chemist;
use crate::radio::{RadioEntry, RadioLog};
use crate::utility_ai::janitor::{spawn_residue, FloorResidue, ResidueKind};
use crate::AppState;

/// A deliberate hand transfer is ten units, but standing in a spill should be
/// a warning before it is a death sentence.
const PUDDLE_TOUCH_DOSE: Units = Units::whole(2);
const PUDDLE_LIFETIME: f32 = 50.0;
const FUEL_LIFETIME: f32 = 300.0;
/// Cleaning strength from which a cleaner also puts a burning spill out.
const SMOTHER_STRENGTH: f32 = 1.5;
const MIN_RADIUS: f32 = 0.28;
const MAX_RADIUS: f32 = 1.35;
const MERGE_PADDING: f32 = 0.10;
const PROP_DISSOLVE_STRENGTH: f32 = 3.0;

pub struct ChemWorldPlugin;

impl Plugin for ChemWorldPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                publish_spill_hazards.before(crate::npc_motion::snapshot),
                // Same slot as blast displacement: after every walker has
                // moved, before Medical attaches anyone.
                step_out_of_spills
                    .after(crate::utility_ai::UtilityAiSet::Navigate)
                    .before(crate::utility_ai::UtilityAiSet::Attach),
                complain_about_mess.run_if(crate::session::career_session),
            )
                .run_if(is_authority)
                .run_if(in_state(AppState::Playing)),
        );
        app.add_message::<ChemicalExposure>()
            .add_message::<crate::combat::Assaulted>()
            .add_message::<EmitWorldSfx>()
            .add_systems(
                Update,
                (
                    (
                        seat_puddles,
                        initialize_puddle_profile,
                        extinguish_with_new_puddles,
                        clean_with_new_puddles,
                        affect_world_with_new_puddles,
                        spread_puddle_ignition,
                        finish_activations,
                        merge_puddles,
                        slip_bodies_in_puddles,
                        react_puddles.before(crate::hazards::ReactionHazards),
                        expose_bodies_to_puddles,
                        apply_lingering_effects,
                        age_puddles.after(crate::hazards::ReactionHazards),
                        respond_to_unwanted_exposure.run_if(crate::session::career_session),
                        coat::coat_from_exposures,
                        coat::wear_coats,
                    )
                        .chain()
                        .run_if(is_authority),
                    (
                        mark_reactive_station_props.before(affect_world_with_new_puddles),
                        present_corroded_props.after(affect_world_with_new_puddles),
                    )
                        .chain(),
                    build_puddle_visuals,
                    update_puddle_visuals,
                    update_puddle_lights,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// Persistent, replicated chemistry on the floor.
/// Required locally as well as on the authority: replicated puddles must be
/// valid visibility parents before their liquid and particle children spawn.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[require(Visibility)]
pub struct ChemicalPuddle {
    pub solution: Solution,
    pub radius: f32,
    pub remaining: f32,
    /// Who made the spill, when attributable. Entity mapping is supplied by
    /// Bevy's component derive through `#[entities]`.
    #[entities]
    pub owner: Option<Entity>,
    pub ignited: bool,
    /// Nonzero while the spill holds a slippery reagent.
    pub slippery: f32,
    /// How hard it throws somebody: below 1 only catches a runner.
    #[serde(default)]
    pub slip_strength: f32,
    /// Fuel strength and remaining lifetime, set by oil/napalm profiles.
    pub flammable_intensity: f32,
    pub flammable_remaining: f32,
    /// Extra status intensity applied by an ignition world effect.
    pub ignition_intensity: f32,
    /// Surface cold applied to anyone who touches it.
    pub chill_intensity: f32,
    /// Radius retained by a foam carrier even as its liquid payload is dosed.
    #[serde(default)]
    pub foam_radius: f32,
    /// Visual height of expanded foam. Zero is an ordinary puddle.
    #[serde(default)]
    pub foam_height: f32,
    /// Solid foam temporarily blocks movement until this entity expires.
    #[serde(default)]
    pub foam_solid: bool,
    /// Cleaning wash acts on overlaps, never merges into them, then quickly
    /// evaporates. This preserves any second world effect on the same reagent
    /// (hydrogen peroxide also corrodes) until that one-shot pass runs.
    pub cleaner: bool,
    /// Out of the wall or ceiling a film clings to; `None` for a floor spill.
    /// A film is a spill like any other (it reacts, burns, cleans and
    /// corrodes) but nobody stands in it, and `spray` drips it off.
    #[serde(default)]
    pub normal: Option<Vec3>,
}

impl ChemicalPuddle {
    pub fn on_floor(&self) -> bool {
        self.normal.is_none()
    }

    pub fn from_solution(solution: Solution, owner: Option<Entity>) -> Self {
        let radius = radius_for(solution.total_volume());
        Self {
            solution,
            radius,
            remaining: PUDDLE_LIFETIME,
            owner,
            ignited: false,
            slippery: 0.0,
            slip_strength: 0.0,
            flammable_intensity: 0.0,
            flammable_remaining: 0.0,
            ignition_intensity: 0.0,
            chill_intensity: 0.0,
            foam_radius: 0.0,
            foam_height: 0.0,
            foam_solid: false,
            cleaner: false,
            normal: None,
        }
    }
}

/// Why a dose reached somebody. Route answers *how it entered*; source answers
/// *what interaction caused it*.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureSource {
    Direct,
    Smoke,
    Puddle,
}

/// Authority-owned record of a chemical exposure.
///
/// `solution` is a snapshot taken before [`Bloodstream::receive`] consumes the
/// dose. The booleans are explicit authorization context rather than something
/// a downstream reputation system has to reconstruct after the bloodstream has
/// already reacted and metabolised.
#[derive(Message, Clone, Debug)]
pub struct ChemicalExposure {
    pub actor: Option<Entity>,
    pub target: Entity,
    pub route: Route,
    pub source: ExposureSource,
    pub solution: Solution,
    pub authorized: bool,
    pub helpful: bool,
    pub harmful: bool,
    pub illicit: bool,
    pub overdose: bool,
}

/// Classifies a dose against its intended recipient before it lands.
pub fn assess_exposure(
    solution: &Solution,
    route: Route,
    body: &Body,
    blood: &Bloodstream,
    db: &ChemDb,
) -> ExposureAssessment {
    let current = blood.0.contents();
    let mut assessment = ExposureAssessment::default();

    // A medicine is only "helpful" when at least one of its beneficial
    // operations has work to do right now. This keeps, for example, burn
    // medicine splashed onto somebody with only brute trauma from being
    // treated as tolerated first aid merely because both facts are medical.
    let current_has_harmful_reagent = current.iter().any(|(id, amount)| {
        let reagent = db.reagents.get(*id);
        reagent.effects.iter().any(|effect| effect.is_harmful())
            || reagent.categories.iter().any(|category| {
                matches!(
                    category,
                    Category::Illicit | Category::Poisons | Category::Pyrotechnics
                )
            })
            || reagent.overdose.is_some_and(|limit| *amount > limit)
    });

    for (id, amount) in solution.iter() {
        let reagent = db.reagents.get(id);
        let incoming = Units::from_f64(amount.as_f64() * route.absorbed().as_f64());
        let already_present = current
            .iter()
            .find_map(|(present, amount)| (*present == id).then_some(*amount))
            .unwrap_or(Units::ZERO);

        let legitimately_medical = reagent
            .categories
            .iter()
            .any(|category| category.is_legitimately_orderable());
        let addresses_current_need = reagent.effects.iter().any(|effect| match *effect {
            ReagentEffect::Heal(kind, amount) => {
                amount.is_positive() && body.0.damage.get(kind).is_positive()
            }
            ReagentEffect::TopicalHeal(kind, amount) => {
                route.topical_scale() > 0.0
                    && amount.is_positive()
                    && body.0.damage.get(kind).is_positive()
            }
            ReagentEffect::ConditionalHeal {
                required,
                kind,
                amount,
            } => {
                amount.is_positive()
                    && blood.0.status(required).intensity > 0.0
                    && body.0.damage.get(kind).is_positive()
            }
            ReagentEffect::CriticalHeal(kind, amount) => {
                amount.is_positive()
                    && body.0.total() >= chem_sim::CRITICAL_DAMAGE
                    && body.0.damage.get(kind).is_positive()
            }
            ReagentEffect::Counter {
                kind,
                seconds,
                intensity,
            } => {
                seconds > 0.0
                    && intensity > 0.0
                    && blood.0.status(kind).remaining > 0.0
                    && blood.0.status(kind).intensity > 0.0
            }
            ReagentEffect::Purge(amount) => amount.is_positive() && current_has_harmful_reagent,
            ReagentEffect::MedicinePurge(..)
            | ReagentEffect::VolumeScaledHarm(..)
            | ReagentEffect::DelayedStatus { .. }
            | ReagentEffect::ConditionalHarm { .. }
            | ReagentEffect::AccumulatedHarm(..)
            | ReagentEffect::DelayedHarm { .. } => false,
            // Stabilization really does address any current injury by raising
            // the collapse threshold. Other status additions are preventive,
            // recreational, or harmful rather than treatment of an existing
            // condition; medicines such as mannitol/synaptizine declare their
            // curative work explicitly with Counter effects.
            ReagentEffect::Status {
                kind: StatusKind::Stabilized,
                seconds,
                intensity,
            } => seconds > 0.0 && intensity > 0.0 && body.0.is_hurt(),
            ReagentEffect::Harm(..) | ReagentEffect::Contact(..) | ReagentEffect::Status { .. } => {
                false
            }
        });
        assessment.helpful |= legitimately_medical && addresses_current_need;
        assessment.illicit |= reagent.categories.contains(&Category::Illicit);
        assessment.overdose |= reagent
            .overdose
            .is_some_and(|limit| already_present + incoming > limit);
        // A medicine's side effect (helbital's breathlessness, libital's
        // toxin) is the price of the treatment, not harm: under its overdose
        // limit it is still clean help. Counting it made every such tier
        // fail at the bedside and escalate.
        assessment.harmful |= (!legitimately_medical
            && reagent.effects.iter().any(|effect| effect.is_harmful()))
            || reagent.categories.contains(&Category::Poisons)
            || reagent.categories.contains(&Category::Pyrotechnics);
    }

    assessment.harmful |= assessment.illicit || assessment.overdose;
    assessment
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExposureAssessment {
    pub helpful: bool,
    pub harmful: bool,
    pub illicit: bool,
    pub overdose: bool,
}

/// Whether a clean dose is one the target's active request explicitly permits.
/// This is intentionally narrower than delivery grading: partial treatment is
/// still consensual, but a mixed beaker cannot use one requested ingredient to
/// launder an unwanted contaminant.
pub fn order_authorizes_dose(
    solution: &Solution,
    order: &Order,
    kind: OrderKind,
    db: &ChemDb,
) -> bool {
    if solution.len() != 1 {
        return false;
    }
    let Some((reagent, amount)) = solution.iter().next() else {
        return false;
    };
    if !amount.is_positive() {
        return false;
    }
    crate::orders::wanted_for(order, kind, db).accepts(db, reagent)
}

/// Marks a prop that chemistry is allowed to corrode. Doors are intrinsically
/// reactive; ordinary scenery is opt-in so a thermite splash cannot dissolve
/// the whole authored map.
#[derive(Component, Default)]
pub struct ChemicallyReactive;

/// Deduplicates the victim response to one continuing cloud/spill/direct dose.
/// A victim leaves after reporting, so one marker covers the remaining life of
/// that entity without conflating "already leaving" with "already reported".
#[derive(Component)]
struct ReportedChemicalIncident;

/// The storage locker is authored station equipment but not required to make
/// an order, making it a safe, real prop on which to expose the corrosion
/// system without letting thermite permanently soft-lock the core chemistry
/// lanes. Derived on every peer from replicated machine kind.
fn mark_reactive_station_props(
    mut commands: Commands,
    machines: Query<(Entity, &crate::machines::Machine), Added<crate::machines::Machine>>,
) {
    for (entity, machine) in &machines {
        if machine.kind == crate::machines::MachineKind::Locker {
            commands.entity(entity).insert(ChemicallyReactive);
        }
    }
}

/// A corroded reactive prop is dissolved: no collision, no interaction, and
/// no visible shell. This runs on every peer because those three components
/// are locally derived presentation/geometry while `Corroded` is replicated.
fn present_corroded_props(
    mut commands: Commands,
    props: Query<
        (Entity, &crate::door::Corroded),
        (With<ChemicallyReactive>, Changed<crate::door::Corroded>),
    >,
) {
    for (entity, corrosion) in &props {
        if corrosion.strength < PROP_DISSOLVE_STRENGTH {
            continue;
        }
        commands
            .entity(entity)
            .remove::<crate::lab::Solid>()
            .remove::<crate::interaction::Interactable>()
            .insert(Visibility::Hidden);
    }
}

/// Spawns a floor spill. The caller has already removed the solution from its
/// source, so an empty solution is simply ignored.
pub fn spawn_puddle(
    commands: &mut Commands,
    solution: Solution,
    point: Vec3,
    owner: Option<Entity>,
) -> Option<Entity> {
    if solution.total_volume().is_zero() {
        return None;
    }
    let puddle = ChemicalPuddle::from_solution(solution, owner);
    Some(
        commands
            .spawn((
                puddle,
                // Puddles belong to the floor even if the camera ray hit a
                // wall or a person's upper body.
                Transform::from_translation(point),
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ))
            .id(),
    )
}

/// Spawns a film on the wall or ceiling at `point`, facing out along
/// `normal`. Rotated so its +Y is the normal: the floor-spill disc lies flat
/// against the surface without a visual of its own.
/// How far a film sits off the face it wets, so it draws in front of it.
pub const FILM_LIFT: f32 = 0.01;
/// Acid marks the station keeps before new spills stop etching.
const MAX_ETCHES: usize = 64;

/// Both on the floor, or both on one wall or ceiling face. A film never
/// joins or marks over the floor spill under it.
fn same_surface(a: Option<Vec3>, b: Option<Vec3>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.dot(b) > 0.9,
        _ => false,
    }
}

pub fn spawn_film(
    commands: &mut Commands,
    solution: Solution,
    point: Vec3,
    normal: Vec3,
    owner: Option<Entity>,
) -> Option<Entity> {
    if solution.total_volume().is_zero() {
        return None;
    }
    let normal = normal.normalize_or(Vec3::Y);
    let mut film = ChemicalPuddle::from_solution(solution, owner);
    film.normal = Some(normal);
    Some(
        commands
            .spawn((
                film,
                Transform::from_translation(point + normal * FILM_LIFT)
                    .with_rotation(Quat::from_rotation_arc(Vec3::Y, normal)),
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ))
            .id(),
    )
}

/// Floor spills reach each other across the floor, whatever the height of
/// the step between; a film on a wall or ceiling reaches only what is
/// actually that close, so one on the ceiling never acts on the floor below.
fn spill_distance(a: Vec3, a_floor: bool, b: Vec3, b_floor: bool) -> f32 {
    if a_floor && b_floor {
        horizontal_distance(a, b)
    } else {
        a.distance(b)
    }
}

pub(crate) fn radius_for(volume: Units) -> f32 {
    (MIN_RADIUS + volume.as_f32().sqrt() * 0.075).clamp(MIN_RADIUS, MAX_RADIUS)
}

/// Resolves declarative reagent world profiles once, when a spill first
/// enters the station simulation.
fn initialize_puddle_profile(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut puddles: Query<
        (
            Entity,
            &Transform,
            &mut ChemicalPuddle,
            Option<&PuddleActivation>,
        ),
        Or<(Added<ChemicalPuddle>, With<PuddleActivation>)>,
    >,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for (entity, transform, mut puddle, fresh) in &mut puddles {
        let active = fresh.map_or_else(|| puddle.solution.clone(), |fresh| fresh.0.clone());
        let contents: Vec<_> = active.iter().collect();
        let mut smoke_radius: f32 = 0.0;
        let mut smoke_seconds: f32 = 0.0;
        let mut is_cleaner = false;
        let mut ignited_here = false;

        for (reagent, amount) in contents {
            let purity = active.purity_of(reagent).clamp(0.0, 1.0);
            // Fuel does not evaporate in a minute; a laid charge or fuse waits.
            if db.reagents.get(reagent).material.fuel.is_some() {
                puddle.remaining = puddle.remaining.max(FUEL_LIFETIME);
            }
            for effect in &db.reagents.get(reagent).world_effects {
                match *effect {
                    WorldEffect::Clean { strength } => {
                        is_cleaner |= strength * purity > 0.0;
                    }
                    WorldEffect::Ignite { intensity, seconds } => {
                        let intensity = intensity * purity;
                        let seconds = seconds * purity;
                        if intensity > 0.0 && seconds > 0.0 {
                            ignited_here |= !puddle.ignited;
                            puddle.ignited = true;
                            puddle.ignition_intensity = puddle.ignition_intensity.max(intensity);
                            puddle.remaining = puddle.remaining.max(seconds);
                        }
                    }
                    WorldEffect::ReleaseSmoke { radius, seconds } => {
                        // Area scales by sqrt so its affected area, not its
                        // diameter, remains proportional to chemical quality.
                        smoke_radius = smoke_radius.max(radius * purity.sqrt());
                        smoke_seconds = smoke_seconds.max(seconds * purity);
                    }
                    // Slick and fuel spills are what traps are built from, so
                    // their authored seconds are also how long the spill lasts.
                    WorldEffect::Slippery { seconds, strength } => {
                        puddle.slippery = puddle.slippery.max(seconds * purity);
                        puddle.slip_strength = puddle.slip_strength.max(strength * purity);
                        puddle.remaining = puddle.remaining.max(seconds);
                    }
                    WorldEffect::Flammable { intensity, seconds } => {
                        puddle.flammable_intensity =
                            puddle.flammable_intensity.max(intensity * purity);
                        puddle.flammable_remaining =
                            puddle.flammable_remaining.max(seconds * purity);
                        puddle.remaining = puddle.remaining.max(seconds);
                    }
                    WorldEffect::Chill { kelvin_per_unit } => {
                        puddle.solution.temperature.0 = (puddle.solution.temperature.0
                            - kelvin_per_unit * amount.as_f32() * purity)
                            .max(120.0);
                        puddle.chill_intensity = puddle
                            .chill_intensity
                            .max((kelvin_per_unit * purity / 2.0).clamp(0.0, 2.5));
                    }
                    WorldEffect::ExpandFoam {
                        radius,
                        seconds,
                        solid,
                    } => {
                        let radius = radius * purity.sqrt();
                        let seconds = seconds * purity;
                        if radius > 0.0 && seconds > 0.0 {
                            let first_foam = puddle.foam_radius <= 0.0;
                            puddle.foam_radius = puddle.foam_radius.max(radius);
                            puddle.radius = puddle.radius.max(radius);
                            puddle.remaining = if first_foam {
                                seconds
                            } else {
                                puddle.remaining.max(seconds)
                            };
                            puddle.foam_height =
                                puddle.foam_height.max(if solid { 1.2 } else { 0.12 });
                            puddle.foam_solid |= solid;
                        }
                    }
                    WorldEffect::Corrode { .. }
                    | WorldEffect::Flash { .. }
                    | WorldEffect::Extinguish { .. }
                    | WorldEffect::Aura { .. }
                    | WorldEffect::Glow { .. }
                    | WorldEffect::Electrify { .. }
                    | WorldEffect::Sticky { .. }
                    | WorldEffect::Nourish { .. } => {}
                }
            }
        }

        if puddle.foam_solid {
            commands.entity(entity).insert(crate::lab::Solid {
                half_extents: Vec3::new(
                    puddle.foam_radius * 0.55,
                    puddle.foam_height * 0.5,
                    puddle.foam_radius * 0.55,
                ),
            });
        }

        if smoke_radius > 0.0 {
            // The spill keeps releasing for as long as its reagent says.
            crate::hazards::spawn_smoke(
                &mut commands,
                crate::hazards::SmokeKind::Spill {
                    seconds: smoke_seconds,
                },
                smoke_radius,
                puddle.solution.clone(),
                puddle.owner,
                transform.translation,
            );
            // Smoke Powder is transportable in glass and vents when released;
            // it does not also leave a duplicate dose on the floor.
            puddle.solution.clear();
            puddle.remaining = 0.0;
            emit_world_sfx(&mut sounds, Sfx::HazardSmoke, transform.translation);
        } else if is_cleaner {
            // A cleaner spill acts, then evaporates instead of becoming the
            // next residue somebody has to clean.
            puddle.remaining = puddle.remaining.min(3.0);
            puddle.cleaner = true;
        }
        if ignited_here {
            emit_world_sfx(&mut sounds, Sfx::Ignite, transform.translation);
        }

        // Ensure Changed<ChemicalPuddle> readers see the initialized profile
        // even if the profile happened to contain only zero-independent data.
        let _ = entity;
    }
}

/// Area extinguishers act once when released. A `ParamSet` separates reading
/// the new carrier from mutating every puddle it reaches, preserving the
/// source mixture for ordinary contact exposure afterward.
#[allow(clippy::type_complexity)]
fn extinguish_with_new_puddles(
    db: Res<ChemDb>,
    mut sets: ParamSet<(
        Query<
            (
                Entity,
                &Transform,
                &ChemicalPuddle,
                Option<&PuddleActivation>,
            ),
            Or<(Added<ChemicalPuddle>, With<PuddleActivation>)>,
        >,
        Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    )>,
    mut bodies: Query<(&Transform, &mut Bloodstream)>,
) {
    let sources: Vec<(Entity, Vec3, bool, f32, f32)> = sets
        .p0()
        .iter()
        .filter_map(|(entity, transform, puddle, fresh)| {
            let active = fresh.map_or(&puddle.solution, |fresh| &fresh.0);
            let mut radius = 0.0f32;
            let mut seconds = 0.0f32;
            for (reagent, _) in active.iter() {
                let purity = active.purity_of(reagent).clamp(0.0, 1.0);
                for effect in &db.reagents.get(reagent).world_effects {
                    if let WorldEffect::Extinguish {
                        radius: authored_radius,
                        seconds: authored_seconds,
                    } = *effect
                    {
                        radius = radius.max(authored_radius * purity.sqrt());
                        seconds = seconds.max(authored_seconds * purity);
                    }
                }
            }
            (radius > 0.0 && seconds > 0.0).then_some((
                entity,
                transform.translation,
                puddle.on_floor(),
                radius,
                seconds,
            ))
        })
        .collect();

    for (source, position, floor, radius, seconds) in sources {
        for (entity, transform, mut puddle) in sets.p1().iter_mut() {
            if entity != source
                && spill_distance(position, floor, transform.translation, puddle.on_floor())
                    <= radius
            {
                puddle.ignited = false;
                puddle.ignition_intensity = 0.0;
                // A game extinguisher removes the heat sustaining this fire;
                // otherwise the shared material step reignites it immediately.
                puddle.solution.temperature.0 = puddle.solution.temperature.0.min(293.15);
            }
        }
        for (transform, mut blood) in &mut bodies {
            if spill_distance(position, floor, transform.translation, floor) <= radius {
                blood
                    .0
                    .counter_status(StatusKind::Burning, seconds, seconds);
            }
        }
    }
}

/// Cleaner removes overlapping chemical material instead of merely tinting
/// it. A `ParamSet` makes the added-cleaner read and all-puddle mutation
/// explicitly disjoint in time.
fn clean_with_new_puddles(
    mut commands: Commands,
    db: Res<ChemDb>,
    marks: Query<(Entity, &Transform, &FloorResidue)>,
    mut sets: ParamSet<(
        Query<
            (
                Entity,
                &Transform,
                &ChemicalPuddle,
                Option<&PuddleActivation>,
            ),
            Or<(Added<ChemicalPuddle>, With<PuddleActivation>)>,
        >,
        Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    )>,
) {
    let cleaners: Vec<(Entity, Vec3, bool, f32)> = sets
        .p0()
        .iter()
        .filter_map(|(entity, transform, puddle, fresh)| {
            let active = fresh.map_or(&puddle.solution, |fresh| &fresh.0);
            let strength = active
                .iter()
                .filter_map(|(id, _)| {
                    let purity = active.purity_of(id).clamp(0.0, 1.0);
                    db.reagents
                        .get(id)
                        .world_effects
                        .iter()
                        .filter_map(|effect| match effect {
                            WorldEffect::Clean { strength } => Some(*strength * purity),
                            _ => None,
                        })
                        .reduce(f32::max)
                })
                .fold(0.0f32, f32::max);
            (strength > 0.0).then_some((entity, transform.translation, puddle.on_floor(), strength))
        })
        .collect();

    for (cleaner, position, floor, strength) in cleaners {
        let reach = 0.75 + strength * 0.35;
        // Soot and goo wash off with the spill; an etch is in the surface.
        for (mark, at, residue) in &marks {
            if residue.washable()
                && spill_distance(position, floor, at.translation, residue.normal.is_none())
                    <= reach + residue.radius
            {
                commands.entity(mark).despawn();
            }
        }
        let targets: Vec<Entity> = sets
            .p1()
            .iter()
            .filter_map(|(entity, transform, puddle)| {
                (entity != cleaner
                    && spill_distance(position, floor, transform.translation, puddle.on_floor())
                        <= reach)
                    .then_some(entity)
            })
            .collect();
        for target in targets {
            if let Ok((_, _, mut puddle)) = sets.p1().get_mut(target) {
                // A strong cleaner or absorbent smothers a burning spill as
                // it soaks it up; weak bleach just feeds the flames' fuel less.
                if strength >= SMOTHER_STRENGTH {
                    puddle.ignited = false;
                    puddle.ignition_intensity = 0.0;
                    puddle.solution.temperature.0 = puddle.solution.temperature.0.min(293.15);
                }
                let removed = Units::from_f64((strength * 12.0) as f64);
                puddle.solution.take(removed);
                puddle.radius = radius_for(puddle.solution.total_volume());
                puddle.remaining -= strength * 8.0;
            }
        }
    }
}

/// Corrosion and flash are spatial one-shot effects rather than persistent
/// puddle properties.
#[allow(clippy::too_many_arguments)]
fn affect_world_with_new_puddles(
    mut commands: Commands,
    db: Res<ChemDb>,
    puddles: Query<
        (&Transform, &ChemicalPuddle, Option<&PuddleActivation>),
        Or<(Added<ChemicalPuddle>, With<PuddleActivation>)>,
    >,
    mut doors: Query<
        (Entity, &Transform, Option<&mut crate::door::Corroded>),
        With<crate::door::Door>,
    >,
    mut reactive_props: Query<
        (Entity, &Transform, Option<&mut crate::door::Corroded>),
        (With<ChemicallyReactive>, Without<crate::door::Door>),
    >,
    mut bodies: Query<(&Transform, &mut Bloodstream)>,
    marks: Query<(&Transform, &FloorResidue)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut etches: Vec<(Vec3, f32, Option<Vec3>)> = marks
        .iter()
        .filter(|(_, mark)| mark.kind == ResidueKind::Etched)
        .map(|(at, mark)| (at.translation, mark.radius, mark.normal))
        .collect();
    for (transform, puddle, fresh) in &puddles {
        let active = fresh.map_or(&puddle.solution, |fresh| &fresh.0);
        let floor = puddle.on_floor();
        let reach = |other: Vec3| spill_distance(transform.translation, floor, other, floor);
        let mut corrosion_heard = false;
        let mut flash_heard = false;
        for (reagent, _) in active.iter() {
            let purity = active.purity_of(reagent).clamp(0.0, 1.0);
            for effect in &db.reagents.get(reagent).world_effects {
                match *effect {
                    WorldEffect::Corrode { strength } => {
                        let strength = strength * purity;
                        if strength <= 0.0 {
                            continue;
                        }
                        corrosion_heard = true;
                        let radius = 0.65 + strength * 0.45;
                        for (entity, door_transform, corroded) in &mut doors {
                            if reach(door_transform.translation) > radius {
                                continue;
                            }
                            if let Some(mut corroded) = corroded {
                                corroded.strength = corroded.strength.max(strength);
                            } else {
                                commands
                                    .entity(entity)
                                    .insert(crate::door::Corroded { strength });
                            }
                        }
                        for (entity, prop_transform, corroded) in &mut reactive_props {
                            if reach(prop_transform.translation) > radius {
                                continue;
                            }
                            if let Some(mut corroded) = corroded {
                                corroded.strength = corroded.strength.max(strength);
                            } else {
                                commands
                                    .entity(entity)
                                    .insert(crate::door::Corroded { strength });
                            }
                        }
                    }
                    WorldEffect::Flash { radius, seconds } => {
                        let radius = radius * purity.sqrt();
                        let seconds = seconds * purity;
                        if radius <= 0.0 || seconds <= 0.0 {
                            continue;
                        }
                        flash_heard = true;
                        for (body_transform, mut blood) in &mut bodies {
                            if reach(body_transform.translation) <= radius {
                                blood.0.add_status(StatusKind::Blurred, seconds, 2.0);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if corrosion_heard {
            emit_world_sfx(&mut sounds, Sfx::Corrosion, transform.translation);
            // The acid bites the surface it lands on; one mark per patch.
            let surface = transform.translation
                - puddle
                    .normal
                    .map_or(Vec3::Y * 0.018, |normal| normal * FILM_LIFT);
            // ponytail: a full quota stops new etching; despawn the oldest
            // instead if a long shift visibly runs out.
            if etches.len() < MAX_ETCHES
                && !etches.iter().any(|(at, radius, normal)| {
                    same_surface(puddle.normal, *normal) && at.distance(surface) <= *radius
                })
            {
                spawn_residue(
                    &mut commands,
                    ResidueKind::Etched,
                    surface,
                    puddle.radius,
                    puddle.normal,
                );
                etches.push((surface, puddle.radius, puddle.normal));
            }
        }
        if flash_heard {
            emit_world_sfx(&mut sounds, Sfx::Flash, transform.translation);
        }
    }
}

/// Fire propagates deterministically to overlapping fuel. No random ignition
/// roll means the same spill layout behaves identically for every host.
fn spread_puddle_ignition(
    mut puddles: Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    solids: Query<(Entity, &Transform, &crate::lab::Solid)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let flames: Vec<reactions::Spill> = puddles
        .iter()
        .filter(|(_, _, puddle)| puddle.ignited)
        .map(|(entity, transform, puddle)| {
            (entity, transform.translation, puddle.radius, puddle.normal)
        })
        .collect();
    if flames.is_empty() {
        return;
    }
    for (entity, transform, mut puddle) in &mut puddles {
        if puddle.ignited || puddle.flammable_remaining <= 0.0 {
            continue;
        }
        let this = (entity, transform.translation, puddle.radius, puddle.normal);
        if flames
            .iter()
            .any(|flame| reactions::fire_reaches(*flame, this, &solids))
        {
            puddle.ignited = true;
            puddle.ignition_intensity = puddle.ignition_intensity.max(puddle.flammable_intensity);
            emit_world_sfx(&mut sounds, Sfx::Ignite, transform.translation);
        }
    }
}

/// Merge overlapping puddles deterministically. Each entity can take part in
/// at most one merge per frame, preventing an already-commanded despawn from
/// being consumed a second time before deferred commands apply.
fn merge_puddles(
    mut commands: Commands,
    db: Res<ChemDb>,
    solids: Query<(Entity, &Transform, &crate::lab::Solid)>,
    mut puddles: Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    mut observations: Option<ResMut<crate::security::DrugObservations>>,
) {
    let mut snapshot: Vec<(Entity, Vec3, f32, bool, Option<Vec3>)> = puddles
        .iter()
        .map(|(entity, transform, puddle)| {
            (
                entity,
                transform.translation,
                puddle.radius,
                puddle.cleaner,
                puddle.normal,
            )
        })
        .collect();
    snapshot.sort_by_key(|(entity, ..)| entity.to_bits());
    let mut merged = HashSet::new();

    for (index, &(left, left_position, left_radius, left_cleaner, left_normal)) in
        snapshot.iter().enumerate()
    {
        if merged.contains(&left) || left_cleaner {
            continue;
        }
        let Some(&(right, ..)) =
            snapshot[index + 1..]
                .iter()
                .find(|(right, position, radius, cleaner, normal)| {
                    let distance = horizontal_distance(left_position, *position);
                    !*cleaner
                        && same_surface(left_normal, *normal)
                        && !merged.contains(right)
                        && connected(left_position, *position, &solids, left, *right)
                        && (distance <= left_radius.max(*radius)
                            || distance <= left_radius + *radius + MERGE_PADDING
                                && would_react(&puddles, &db, left, *right))
                })
        else {
            continue;
        };

        let Ok([(_, _, mut keep), (_, _, mut consume)]) = puddles.get_many_mut([left, right])
        else {
            continue;
        };
        let amount = consume.solution.total_volume();
        let kept = keep.solution.total_volume().as_f32();
        if let Some(&(_, right_position, ..)) = snapshot.iter().find(|entry| entry.0 == right) {
            let share = amount.as_f32() / (kept + amount.as_f32()).max(f32::EPSILON);
            let rotation = keep.normal.map_or(Quat::IDENTITY, |normal| {
                Quat::from_rotation_arc(Vec3::Y, normal)
            });
            commands.entity(left).insert(
                Transform::from_translation(left_position.lerp(right_position, share))
                    .with_rotation(rotation),
            );
        }
        consume.solution.transfer_to(&mut keep.solution, amount);
        keep.radius = radius_for(keep.solution.total_volume());
        keep.remaining = keep.remaining.max(consume.remaining);
        keep.ignited |= consume.ignited;
        keep.slippery = keep.slippery.max(consume.slippery);
        keep.slip_strength = keep.slip_strength.max(consume.slip_strength);
        keep.flammable_intensity = keep.flammable_intensity.max(consume.flammable_intensity);
        keep.flammable_remaining = keep.flammable_remaining.max(consume.flammable_remaining);
        keep.ignition_intensity = keep.ignition_intensity.max(consume.ignition_intensity);
        keep.chill_intensity = keep.chill_intensity.max(consume.chill_intensity);
        keep.foam_radius = keep.foam_radius.max(consume.foam_radius);
        keep.foam_height = keep.foam_height.max(consume.foam_height);
        keep.foam_solid |= consume.foam_solid;
        keep.radius = keep.radius.max(keep.foam_radius);
        keep.cleaner |= consume.cleaner;
        keep.owner = match (keep.owner, consume.owner) {
            (Some(left), Some(right)) if left == right => Some(left),
            (None, None) => None,
            _ => None,
        };
        merged.insert(left);
        merged.insert(right);
        if keep.foam_solid {
            commands.entity(left).insert(crate::lab::Solid {
                half_extents: Vec3::new(
                    keep.foam_radius * 0.55,
                    keep.foam_height * 0.5,
                    keep.foam_radius * 0.55,
                ),
            });
        }
        commands.entity(right).despawn();
        if let Some(observations) = observations.as_deref_mut() {
            observations.merge_spills(left, right);
        }
    }
}

/// Touching spills combine only when their chemistry interacts. Inert or
/// identical neighbours stay separate, which is what lets a poured line of
/// fuel or lube remain a line instead of collapsing into one blob.
// ponytail: probes a clone per touching pair per frame; cache by contents if
// puddle counts ever grow into the hundreds.
fn would_react(
    puddles: &Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    db: &ChemDb,
    left: Entity,
    right: Entity,
) -> bool {
    let (Ok((_, _, left)), Ok((_, _, right))) = (puddles.get(left), puddles.get(right)) else {
        return false;
    };
    let mut probe = left.solution.clone();
    let mut other = right.solution.clone();
    let amount = other.total_volume();
    other.transfer_to(&mut probe, amount);
    let report = chem_sim::resolve_in_environment(
        &mut probe,
        &db.reactions,
        0.1,
        None,
        &mut chem_sim::ReactionEnvironment::room(0.1),
    );
    !report.events.is_empty() || !report.materials.is_empty()
}

/// Dose everybody standing in a puddle on the metabolism beat.
#[allow(clippy::too_many_arguments)]
fn expose_bodies_to_puddles(
    db: Res<ChemDb>,
    clock: Res<MetabolismClock>,
    mut puddles: Query<(&Transform, &mut ChemicalPuddle)>,
    mut bodies: Query<(Entity, &Transform, &mut Body, &mut Bloodstream)>,
    chemists: Query<(), With<Chemist>>,
    orders: Query<(
        &Order,
        Has<crate::orders::IllicitOrder>,
        Has<crate::orders::CrisisOrder>,
        Has<crate::orders::CounterOrder>,
    )>,
    crisis_targets: Query<(), With<crate::crisis::CrisisResponse>>,
    mut exposures: MessageWriter<ChemicalExposure>,
) {
    if !clock.0.just_finished() {
        return;
    }

    for (puddle_transform, mut puddle) in &mut puddles {
        if puddle.solution.is_empty() {
            continue;
        }
        if !puddle.on_floor() {
            // A burning film licks whoever stands against it; a cold or wet
            // one only reaches them by dripping.
            if puddle.ignited {
                let at = puddle_transform.translation;
                for (target, body_transform, _, mut blood) in &mut bodies {
                    let root = body_transform.translation;
                    let feet = root.y
                        - if chemists.contains(target) {
                            crate::player::EYE_HEIGHT
                        } else {
                            crate::crew::BODY_OFFSET
                        };
                    let nearest = Vec3::new(root.x, at.y.clamp(feet, feet + 1.8), root.z);
                    if at.distance(nearest) <= puddle.radius + 0.4 {
                        blood.0.add_status(
                            StatusKind::Burning,
                            5.0,
                            puddle.ignition_intensity.max(0.75),
                        );
                    }
                }
            }
            continue;
        }
        for (target, body_transform, mut body, mut blood) in &mut bodies {
            if !underfoot(
                puddle_transform.translation.y,
                body_transform.translation.y,
                chemists.contains(target),
            ) || horizontal_distance(puddle_transform.translation, body_transform.translation)
                > puddle.radius
            {
                continue;
            }
            let mut dose = puddle.solution.split(PUDDLE_TOUCH_DOSE);
            if dose.is_empty() {
                break;
            }
            let snapshot = dose.clone();
            let assessment = assess_exposure(&snapshot, Route::Touched, &body, &blood, &db);
            blood.0.receive(&mut dose, Route::Touched, &mut body.0, &db);
            if puddle.chill_intensity > 0.0 {
                blood
                    .0
                    .add_status(StatusKind::Chilled, 4.0, puddle.chill_intensity);
            }
            if puddle.ignited {
                blood.0.add_status(
                    StatusKind::Burning,
                    5.0,
                    puddle.ignition_intensity.max(0.75),
                );
            }
            let requested = orders
                .get(target)
                .is_ok_and(|(order, illicit, crisis, counter)| {
                    !assessment.overdose
                        && order_authorizes_dose(
                            &snapshot,
                            order,
                            OrderKind::of(illicit, crisis, counter),
                            &db,
                        )
                });
            let crisis_care = crisis_targets.contains(target)
                && assessment.helpful
                && !assessment.illicit
                && !assessment.overdose;
            exposures.write(ChemicalExposure {
                actor: puddle.owner,
                target,
                route: Route::Touched,
                source: ExposureSource::Puddle,
                solution: snapshot,
                // Walking through your own spill is self-inflicted. A spill
                // made by somebody else is never affirmative treatment.
                authorized: puddle.owner == Some(target)
                    || chemists.contains(target)
                    || requested
                    || crisis_care,
                helpful: assessment.helpful,
                harmful: assessment.harmful,
                illicit: assessment.illicit,
                overdose: assessment.overdose,
            });
        }
        puddle.radius = radius_for(puddle.solution.total_volume()).max(puddle.foam_radius);
    }
}

/// The disc an NPC should keep out of, if this spill is one worth avoiding.
///
/// Burning, slick, harmful-on-contact or giving off a harmful aura. Plain
/// water (which only catches a runner) and spilled medicine are not.
fn hazard_extent(puddle: &ChemicalPuddle, db: &ChemDb) -> Option<f32> {
    let mut extent = None::<f32>;
    let mut mark = |radius: f32| extent = Some(extent.map_or(radius, |e| e.max(radius)));
    if puddle.ignited || puddle.slip_strength >= 1.0 {
        mark(puddle.radius);
    }
    for (id, _) in puddle.solution.iter() {
        let reagent = db.reagents.get(id);
        let purity = puddle.solution.purity_of(id).clamp(0.0, 1.0);
        if reagent.effects.iter().any(|effect| effect.is_harmful()) {
            mark(puddle.radius);
        }
        for effect in &reagent.world_effects {
            match *effect {
                WorldEffect::Aura { status, radius, .. } if status.is_harmful() => {
                    mark(radius * purity.sqrt())
                }
                WorldEffect::Slippery { .. } => {}
                effect if effect.is_harmful() => mark(puddle.radius),
                _ => {}
            }
        }
    }
    extent
}

/// Hands the walkers this frame's dangerous spills to steer around.
fn publish_spill_hazards(
    db: Res<ChemDb>,
    puddles: Query<(&Transform, &ChemicalPuddle)>,
    motion: Option<ResMut<crate::npc_motion::NpcMotion>>,
) {
    let Some(mut motion) = motion else {
        return;
    };
    motion.set_hazards(
        puddles
            .iter()
            .filter(|(_, puddle)| puddle.on_floor())
            .filter_map(|(transform, puddle)| {
                hazard_extent(puddle, &db).map(|radius| (transform.translation, radius))
            })
            .collect(),
    );
}

/// How fast a crew member backs out of a spill that formed around them.
const STEP_OUT_SPEED: f32 = 1.3;

/// Crew already standing in a dangerous spill (it was poured at them, or a
/// fire spread to their post) move out of it. Walkers avoid entering one on
/// their own; this covers the people who were there first.
fn step_out_of_spills(
    time: Res<Time>,
    motion: Option<Res<crate::npc_motion::NpcMotion>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut crew: Query<(&mut Transform, &Body, &Bloodstream), With<crate::crew::CrewMember>>,
) {
    let Some(motion) = motion else {
        return;
    };
    if motion.hazards().is_empty() {
        return;
    }
    let step = STEP_OUT_SPEED * time.delta_secs();
    for (mut transform, body, blood) in &mut crew {
        if body.0.collapsed || blood.0.movement_multiplier() <= 0.0 {
            continue;
        }
        let at = transform.translation;
        let Some(&(centre, radius)) = motion.hazards().iter().find(|(centre, radius)| {
            (at.y - centre.y).abs() < 1.5 && horizontal_distance(at, *centre) < *radius
        }) else {
            continue;
        };
        let mut away = at - centre;
        away.y = 0.0;
        let away = if away.length_squared() < 0.0001 {
            Vec3::X
        } else {
            away.normalize()
        };
        let candidate = at + away * step.min(radius);
        transform.translation = areas.as_deref().map_or(candidate, |areas| {
            areas.contain_on_surface(candidate, crate::nav::NAV_RADIUS, crate::crew::BODY_OFFSET)
        });
    }
}

/// How long a chemist's spill may lie before passing crew complain about it.
const MESS_GRACE: f32 = 45.0;
/// How close crew have to come to a spill to notice it.
const MESS_NOTICE_RANGE: f32 = 2.5;

/// Crew who walk past a spill a chemist left lying around call it out, and
/// their department thinks a little less of Chemistry. Once per spill, and
/// only for spills a chemist made: an accident nobody caused is no one's mess,
/// and a cleaner wash is the opposite of one.
#[allow(clippy::too_many_arguments)]
fn complain_about_mess(
    time: Res<Time>,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    crew: Query<(&Transform, &CrewMember), Without<ChemicalPuddle>>,
    chemists: Query<(), With<Chemist>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut shift: Option<ResMut<Shift>>,
    mut radio: Option<ResMut<RadioLog>>,
    mut ages: Local<HashMap<Entity, f32>>,
    mut reported: Local<HashSet<Entity>>,
) {
    ages.retain(|entity, _| puddles.contains(*entity));
    reported.retain(|entity| puddles.contains(*entity));
    for (entity, transform, puddle) in &puddles {
        let age = ages.entry(entity).or_default();
        *age += time.delta_secs();
        if *age < MESS_GRACE
            || puddle.cleaner
            || reported.contains(&entity)
            || !puddle.owner.is_some_and(|owner| chemists.contains(owner))
        {
            continue;
        }
        let at = transform.translation;
        // Only someone with a department, and so a radio and an opinion of
        // Chemistry: a passing visitor is not who calls it in.
        let Some((_, member)) = crew.iter().find(|(crew_at, member)| {
            Department::from_role(&member.role).is_some()
                && (crew_at.translation.y - at.y).abs() < 2.5
                && horizontal_distance(crew_at.translation, at) <= MESS_NOTICE_RANGE
        }) else {
            continue;
        };
        reported.insert(entity);
        if let (Some(shift), Some(department)) =
            (shift.as_deref_mut(), Department::from_role(&member.role))
        {
            shift.adjust(department, -1);
        }
        if let Some(radio) = radio.as_deref_mut() {
            let room = areas.as_deref().and_then(|areas| areas.room_at(at));
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    format!(
                        "Somebody's left a chemical spill {}. Chemistry, clean up after yourselves.",
                        crate::crew::in_room(room)
                    ),
                )
                .speaker(member.name.clone())
                .negative(),
            );
        }
    }
}

/// Walking pace, below which nobody is moving fast enough to lose their feet.
const SLIP_MIN_SPEED: f32 = 0.8;
/// A sprint, the only thing a `strength < 1` spill (water) can catch.
const SLIP_RUNNING_SPEED: f32 = 5.0;
/// Seconds after getting up before the same floor can take you down again.
const SLIP_GRACE: f32 = 1.5;

/// Anybody moving across a slick spill goes down, slides the way they were
/// going, and lets go of what they were carrying. Every frame rather than on
/// the dosing beat: a slip is about the step you took, not a dose.
///
/// Movement is read as the change in position since last frame, which treats
/// chemists and crew identically without reaching into either's controller.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn slip_bodies_in_puddles(
    time: Res<Time>,
    puddles: Query<(&Transform, &ChemicalPuddle)>,
    mut bodies: Query<
        (Entity, &mut Transform, &mut Bloodstream),
        (With<Body>, Without<ChemicalPuddle>),
    >,
    chemists: Query<(), With<Chemist>>,
    solids: Query<(&Transform, &crate::lab::Solid), (Without<Body>, Without<ChemicalPuddle>)>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut tracked: Local<HashMap<Entity, (Vec3, f32)>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let dt = time.delta_secs();
    let now = time.elapsed_secs();
    tracked.retain(|entity, _| bodies.contains(*entity));
    for (entity, mut transform, mut blood) in &mut bodies {
        let position = transform.translation;
        let (last, immune_until) = tracked.get(&entity).copied().unwrap_or((position, 0.0));
        tracked.insert(entity, (position, immune_until));
        if dt <= 0.0 || now < immune_until {
            continue;
        }
        let mut step = position - last;
        step.y = 0.0;
        let speed = step.length() / dt;
        if speed < SLIP_MIN_SPEED {
            continue;
        }
        let chemist = chemists.contains(entity);
        let strength = puddles
            .iter()
            .filter(|(puddle_transform, puddle)| {
                puddle.slip_strength > 0.0
                    && puddle.on_floor()
                    && underfoot(puddle_transform.translation.y, position.y, chemist)
                    && horizontal_distance(puddle_transform.translation, position) <= puddle.radius
            })
            .map(|(_, puddle)| puddle.slip_strength)
            .fold(0.0f32, f32::max);
        if strength <= 0.0 || (strength < 1.0 && speed < SLIP_RUNNING_SPEED) {
            continue;
        }

        let down = (0.8 + strength * 0.8).min(3.0);
        blood.0.add_status(StatusKind::KnockedDown, down, 1.0);
        let slide = step.normalize_or_zero() * (0.5 + strength * 0.9).min(3.0);
        transform.translation = crate::player::resolve_forced_body_position(
            position,
            slide,
            if chemist {
                crate::player::EYE_HEIGHT
            } else {
                crate::crew::BODY_OFFSET
            },
            solids.iter(),
            areas.as_deref(),
        );
        // `body::drop_items_when_knocked_down` lets go of what they carried.
        tracked.insert(entity, (transform.translation, now + down + SLIP_GRACE));
        emit_world_sfx(&mut sounds, Sfx::Slip, position);
    }
}

/// Whether a spill at `floor` is on the floor this body is standing on.
///
/// A chemist's root is at eye height and a crew member's at body centre
/// (`crew::BODY_OFFSET`), so the spill must lie between just below the feet
/// and just above the root. Treating every root as feet used to put crew
/// 0.93m "above" any spill, so no NPC was ever dosed, slipped or shocked.
fn underfoot(floor: f32, root: f32, chemist: bool) -> bool {
    let offset = if chemist {
        crate::player::EYE_HEIGHT
    } else {
        crate::crew::BODY_OFFSET
    };
    floor >= root - offset - 0.8 && floor <= root + 0.8
}

/// The strongest value `pick` finds among a spill's reagents, scaled by
/// each reagent's purity.
fn strongest(solution: &Solution, db: &ChemDb, pick: impl Fn(WorldEffect) -> Option<f32>) -> f32 {
    let mut best = 0.0f32;
    for (id, _) in solution.iter() {
        let purity = solution.purity_of(id).clamp(0.0, 1.0);
        for effect in &db.reagents.get(id).world_effects {
            if let Some(value) = pick(*effect) {
                best = best.max(value * purity);
            }
        }
    }
    best
}

/// Spills that keep acting on the room for as long as they lie there, without
/// dosing anyone: auras, sticky floors and live current. On the metabolism
/// beat, the same cadence as puddle contact, and topped up by exactly one
/// beat so a status lasts as long as you stay and fades once you leave.
#[allow(clippy::type_complexity)]
fn apply_lingering_effects(
    db: Res<ChemDb>,
    clock: Res<MetabolismClock>,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    solids: Query<(Entity, &Transform, &crate::lab::Solid)>,
    mut bodies: Query<(Entity, &Transform, &mut Body, &mut Bloodstream), Without<ChemicalPuddle>>,
    chemists: Query<(), With<Chemist>>,
) {
    if !clock.0.just_finished() {
        return;
    }
    let beat = chem_sim::body::TICK_SECONDS;

    // Current starts in every electrified spill and runs on through any
    // touching spill with water in it, weakening a little at each hop.
    let mut live: HashMap<Entity, f32> = HashMap::new();
    let mut frontier = Vec::new();
    for (entity, _, puddle) in &puddles {
        let charge = strongest(&puddle.solution, &db, |effect| match effect {
            WorldEffect::Electrify { intensity } => Some(intensity),
            _ => None,
        });
        if charge > 0.0 {
            live.insert(entity, charge);
            frontier.push(entity);
        }
    }
    while let Some(source) = frontier.pop() {
        let Ok((_, from, from_puddle)) = puddles.get(source) else {
            continue;
        };
        let charge = live[&source] * 0.8;
        for (entity, to, puddle) in &puddles {
            if live.contains_key(&entity)
                || !puddle
                    .solution
                    .iter()
                    .any(|(id, _)| db.reagents.get(id).material.water)
                || !touching(
                    from.translation,
                    from_puddle.radius,
                    to.translation,
                    puddle.radius,
                )
                || !connected(from.translation, to.translation, &solids, source, entity)
            {
                continue;
            }
            live.insert(entity, charge);
            frontier.push(entity);
        }
    }

    for (entity, transform, mut body, mut blood) in &mut bodies {
        let chemist = chemists.contains(entity);
        for (puddle_entity, puddle_transform, puddle) in &puddles {
            let at_feet = puddle.on_floor()
                && underfoot(
                    puddle_transform.translation.y,
                    transform.translation.y,
                    chemist,
                );
            // Fumes and radiation reach a little further up and down.
            let height = (puddle_transform.translation.y - transform.translation.y).abs();
            let distance = horizontal_distance(puddle_transform.translation, transform.translation);
            if at_feet && distance <= puddle.radius {
                if let Some(&charge) = live.get(&puddle_entity) {
                    let previous = body.0.collapsed;
                    body.0.apply(chem_sim::Damage::of(
                        chem_sim::DamageKind::Burn,
                        Units::from_f64((charge * 2.0) as f64),
                    ));
                    blood.0.reconcile_collapse(&mut body.0, previous);
                    if charge >= 1.5 {
                        blood.0.add_status(StatusKind::KnockedDown, 1.5, 1.0);
                    } else {
                        blood.0.add_status(StatusKind::Unsteady, beat, charge);
                    }
                }
                let drag = strongest(&puddle.solution, &db, |effect| match effect {
                    WorldEffect::Sticky { strength } => Some(strength),
                    _ => None,
                });
                if drag > 0.0 {
                    blood.0.add_status(StatusKind::Sluggish, beat, drag);
                }
            }
            if height > 2.5 {
                continue;
            }
            for (id, _) in puddle.solution.iter() {
                let purity = puddle.solution.purity_of(id).clamp(0.0, 1.0);
                for effect in &db.reagents.get(id).world_effects {
                    if let WorldEffect::Aura {
                        status,
                        radius,
                        intensity,
                    } = *effect
                    {
                        if distance <= radius * purity.sqrt() {
                            blood.0.add_status(status, beat, intensity * purity);
                        }
                    }
                }
            }
        }
    }
}

fn age_puddles(
    mut commands: Commands,
    time: Res<Time>,
    mut puddles: Query<(Entity, &mut ChemicalPuddle)>,
) {
    for (entity, mut puddle) in &mut puddles {
        // A film lasts until `spray` has dripped or evaporated it all.
        if puddle.on_floor() {
            puddle.remaining -= time.delta_secs();
        }
        // Fuel only burns down while lit; a laid trap keeps until somebody
        // lights it or it evaporates.
        if puddle.ignited {
            puddle.flammable_remaining = (puddle.flammable_remaining - time.delta_secs()).max(0.0);
        }
        // Ignited spills burn off faster; the damaging world-effect pass can
        // set this flag without inventing a separate fire entity.
        if puddle.ignited {
            puddle.remaining -= time.delta_secs() * 2.0;
        }
        if puddle.remaining <= 0.0 || puddle.solution.is_empty() {
            commands.entity(entity).despawn();
        }
    }
}

/// One act of harm against a resident, however it was done.
struct Harm {
    actor: Option<Entity>,
    target: Entity,
    /// Before the witness bonus.
    severity: i32,
    /// Reads after "reports being": "splashed with 10u X", "assaulted".
    what: String,
    /// A blow rather than a dose. Security answers a blow in kind
    /// (`combat::security`) instead of leaving.
    blow: bool,
}

/// Consequences for deliberately dosing — or hitting — an ordinary resident
/// without a valid treatment context. A useful, non-overdose treatment on an
/// injured resident is tolerated but deliberately unrewarded.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn respond_to_unwanted_exposure(
    mut commands: Commands,
    mut exposures: MessageReader<ChemicalExposure>,
    mut assaults: MessageReader<crate::combat::Assaulted>,
    db: Option<Res<ChemDb>>,
    mut shift: Option<ResMut<Shift>>,
    mut suspicion: Option<ResMut<crate::antagonist::SecuritySuspicion>>,
    mut radio: Option<ResMut<RadioLog>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut victims: Query<(
        Entity,
        &CrewMember,
        Option<&mut CrewRoute>,
        &Transform,
        &Bloodstream,
        Option<&ReportedChemicalIncident>,
        Has<crate::utility_ai::UtilityAgent>,
        Option<&crate::utility_ai::CurrentAction>,
        Option<&mut crate::utility_ai::ControlOwner>,
        Option<&mut crate::utility_ai::LocomotionOwner>,
        Option<&Body>,
        Option<&crate::combat::InterventionGrounds>,
    )>,
    witnesses: Query<(Entity, &Transform, Option<&Body>), With<CrewMember>>,
    smoke: crate::air::SmokeSight,
) {
    let doses = exposures
        .read()
        .filter(|exposure| {
            let hurtful = exposure.harmful || exposure.illicit || exposure.overdose;
            // Air or a puddle that does a body no harm is just the station's
            // weather: oxygen drifting through Botany wrongs nobody. Only a
            // deliberate, unasked splash is an offence in itself.
            let ambient = exposure.source != ExposureSource::Direct;
            !exposure.authorized && (hurtful || !ambient && !exposure.helpful)
        })
        .map(|exposure| {
            let composition = db
                .as_ref()
                .map(|db| {
                    exposure
                        .solution
                        .iter()
                        .map(|(id, amount)| format!("{amount}u {}", db.reagents.get(id).name))
                        .collect::<Vec<_>>()
                        .join(" + ")
                })
                .filter(|line| !line.is_empty())
                .unwrap_or_else(|| "an unknown chemical".to_string());
            let action = match exposure.source {
                ExposureSource::Direct => exposure.route.label(),
                ExposureSource::Smoke => "exposed to chemical smoke",
                ExposureSource::Puddle => "exposed through a chemical spill",
            };
            Harm {
                actor: exposure.actor,
                target: exposure.target,
                severity: if exposure.illicit || exposure.overdose {
                    3
                } else if exposure.harmful {
                    2
                } else {
                    1
                },
                what: format!("{action} with {composition}"),
                blow: false,
            }
        });
    let blows = assaults.read().map(|assault| Harm {
        actor: Some(assault.actor),
        target: assault.target,
        severity: if assault.armed { 3 } else { 2 },
        what: if assault.armed {
            "assaulted with a weapon".to_string()
        } else {
            "assaulted".to_string()
        },
        blow: true,
    });
    let harms: Vec<Harm> = doses.chain(blows).collect();

    let mut reported_this_frame = HashSet::new();
    for harm in harms {
        let Ok((
            victim_entity,
            victim,
            mut route,
            victim_transform,
            blood,
            reported,
            utility_agent,
            action,
            owner,
            locomotion,
            body,
            grounds,
        )) = victims.get_mut(harm.target)
        else {
            continue;
        };
        // Justified force against an exposed or attacking actor is not a
        // mishap, whether it was a blow or a dose.
        if crate::combat::force_permitted(grounds) {
            continue;
        }
        if reported.is_some() || !reported_this_frame.insert(harm.target) {
            continue;
        }

        let room = areas
            .as_ref()
            .and_then(|areas| areas.room_at(victim_transform.translation));
        let witnessed = crate::crew::seen_by_crew(
            areas.as_deref(),
            harm.target,
            victim_transform.translation,
            witnesses
                .iter()
                .filter(|(_, _, body)| !body.is_some_and(|body| body.0.collapsed))
                .map(|(entity, transform, _)| (entity, transform.translation)),
            smoke.get(),
        );
        // Knocked out by the very blow: nobody is calling this in themselves.
        let muted =
            blood.0.communication_suppression() >= 0.5 || body.is_some_and(|body| body.0.collapsed);
        // An officer who is hit stays and fights; `combat::security` takes
        // them. Everyone else gets out.
        let stays = harm.blow && Department::from_role(&victim.role) == Some(Department::Security);
        if muted && !witnessed {
            // The victim still recognizes the attack and leaves, but cannot
            // identify it over the radio while the status is active. Mark the
            // exposure handled so one lingering puddle cannot repeatedly try
            // to manufacture a report from the same event.
            if !stays {
                send_exposed_victim_away(
                    &mut commands,
                    victim_entity,
                    route.as_deref_mut(),
                    utility_agent,
                    action,
                    owner,
                    locomotion,
                );
            }
            commands
                .entity(harm.target)
                .insert(ReportedChemicalIncident);
            continue;
        }
        let severity = harm.severity + i32::from(witnessed);

        if !stays {
            send_exposed_victim_away(
                &mut commands,
                victim_entity,
                route.as_deref_mut(),
                utility_agent,
                action,
                owner,
                locomotion,
            );
        }
        commands
            .entity(harm.target)
            .insert(ReportedChemicalIncident);
        if let Some(shift) = shift.as_deref_mut() {
            if let Some(department) = Department::from_role(&victim.role) {
                shift.adjust(department, -severity);
            }
        }
        if let Some(suspicion) = suspicion.as_deref_mut() {
            crate::antagonist::nudge_suspicion(suspicion, severity);
        }
        if let Some(radio) = radio.as_deref_mut() {
            let attribution = if harm.actor.is_some() {
                " The source was identified."
            } else {
                ""
            };
            let reporter = if muted {
                format!("A witness reports {} being", victim.name)
            } else {
                format!("{} reports being", victim.name)
            };
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Security,
                    format!(
                        "{} {} {}{}.{}",
                        reporter,
                        harm.what,
                        crate::crew::in_room(room),
                        if witnessed { " with witnesses" } else { "" },
                        attribution
                    ),
                )
                .speaker("Officer Reyes")
                .negative(),
            );
        }
    }
}

fn send_exposed_victim_away(
    commands: &mut Commands,
    entity: Entity,
    route: Option<&mut CrewRoute>,
    utility_agent: bool,
    action: Option<&crate::utility_ai::CurrentAction>,
    owner: Option<Mut<crate::utility_ai::ControlOwner>>,
    locomotion: Option<Mut<crate::utility_ai::LocomotionOwner>>,
) {
    if !utility_agent {
        if let Some(route) = route {
            route.leave();
        }
        return;
    }
    let (Some(mut owner), Some(mut locomotion)) = (owner, locomotion) else {
        return;
    };
    if crate::utility_ai::interrupt_utility_action(
        commands,
        entity,
        action,
        &mut owner,
        &mut locomotion,
        crate::utility_ai::ControlOwner::ScriptedErrand,
        crate::utility_ai::LocomotionOwner::CrewRoute,
    )
    .is_err()
    {
        return;
    }
    let mut route_to_leave = CrewRoute::standing();
    route_to_leave.leave();
    if let Some(route) = route {
        *route = route_to_leave;
    } else {
        commands.entity(entity).insert(route_to_leave);
    }
    commands
        .entity(entity)
        .insert(crate::utility_ai::NpcActivity::Traveling);
}

#[derive(Component)]
pub struct PuddleVisual {
    material: Handle<StandardMaterial>,
}

fn build_puddle_visuals(
    mut commands: Commands,
    db: Option<Res<ChemDb>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    puddles: Query<(Entity, &ChemicalPuddle), Added<ChemicalPuddle>>,
) {
    let Some(db) = db else {
        return;
    };
    for (entity, puddle) in &puddles {
        let [r, g, b] = puddle.solution.color(&db.reagents);
        let material = materials.add(StandardMaterial {
            base_color: Color::srgba(r, g, b, 0.58),
            alpha_mode: AlphaMode::Blend,
            perceptual_roughness: 0.18,
            ..default()
        });
        commands.spawn((
            Mesh3d(meshes.add(Cylinder::new(1.0, 1.0))),
            MeshMaterial3d(material.clone()),
            Transform::from_translation(Vec3::Y * puddle.foam_height.max(0.012) * 0.5).with_scale(
                Vec3::new(puddle.radius, puddle.foam_height.max(0.012), puddle.radius),
            ),
            PuddleVisual { material },
            ChildOf(entity),
        ));
    }
}

fn update_puddle_visuals(
    db: Option<Res<ChemDb>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    puddles: Query<(&ChemicalPuddle, &Children), Changed<ChemicalPuddle>>,
    mut visuals: Query<(&mut Transform, &PuddleVisual)>,
) {
    let Some(db) = db else {
        return;
    };
    for (puddle, children) in &puddles {
        for child in children.iter() {
            if let Ok((mut transform, visual)) = visuals.get_mut(child) {
                let height = puddle.foam_height.max(0.012);
                transform.translation.y = height * 0.5;
                transform.scale = Vec3::new(puddle.radius, height, puddle.radius);
                if let Some(mut material) = materials.get_mut(&visual.material) {
                    let [r, g, b] = puddle.solution.color(&db.reagents);
                    // A burning spill is a dark bed of embers under the flames,
                    // not a lit orange disc that drowns them out.
                    let icy = puddle.chill_intensity > 0.0 && puddle.slip_strength >= 1.5;
                    let slick = puddle.slip_strength > 0.0;
                    material.base_color = if puddle.ignited {
                        Color::srgba(0.10, 0.05, 0.03, 0.88)
                    } else if icy {
                        // Frozen: pale and nearly opaque, the floor barely
                        // showing through.
                        Color::srgba(r * 0.3 + 0.62, g * 0.3 + 0.67, b * 0.3 + 0.70, 0.86)
                    } else {
                        Color::srgba(r, g, b, 0.58)
                    };
                    material.emissive = if puddle.ignited {
                        LinearRgba::new(0.9, 0.16, 0.02, 1.0)
                    } else {
                        heat_glow(puddle.solution.temperature.0)
                    };
                    // Slick spills shine like a wet floor; ice is glassy.
                    (material.perceptual_roughness, material.reflectance) = if puddle.ignited {
                        (0.9, 0.2)
                    } else if icy {
                        (0.12, 0.7)
                    } else if slick {
                        (0.04, 0.9)
                    } else {
                        (0.18, 0.5)
                    };
                }
            }
        }
    }
}

/// Two spills whose edges meet. Fire, heat, cold and current cross this
/// boundary; chemistry only crosses it by merging.
fn touching(left: Vec3, left_radius: f32, right: Vec3, right_radius: f32) -> bool {
    horizontal_distance(left, right) <= left_radius + right_radius + MERGE_PADDING
}

/// A spill's own light: firelight that flickers with the flames, or the
/// steady colour of something that glows. Local presentation, rebuilt from the
/// replicated puddle on every peer.
#[derive(Component)]
struct PuddleLight;

// ponytail: one point light per lit spill, no cap; budget them if a scene
// ever holds dozens of fires at once.
fn update_puddle_lights(
    mut commands: Commands,
    db: Option<Res<ChemDb>>,
    time: Res<Time>,
    puddles: Query<(Entity, &ChemicalPuddle, Option<&Children>)>,
    mut lights: Query<&mut PointLight, With<PuddleLight>>,
) {
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    for (entity, puddle, children) in &puddles {
        let existing =
            children.and_then(|children| children.iter().find(|child| lights.contains(*child)));
        let wanted = if puddle.ignited {
            let seed = (entity.to_bits() % 17) as f32;
            let flicker =
                1.0 + 0.18 * (now * 13.0 + seed).sin() + 0.10 * (now * 29.0 + seed * 2.3).sin();
            Some((
                Color::srgb(1.0, 0.55, 0.20),
                45_000.0 * puddle.ignition_intensity.max(0.75) * flicker,
                3.5 + puddle.ignition_intensity * 1.5,
            ))
        } else {
            let glow = strongest(&puddle.solution, &db, |effect| match effect {
                WorldEffect::Glow { intensity, .. } => Some(intensity),
                _ => None,
            });
            let range = strongest(&puddle.solution, &db, |effect| match effect {
                WorldEffect::Glow { radius, .. } => Some(radius),
                _ => None,
            });
            (glow > 0.0).then(|| {
                let [r, g, b] = puddle.solution.color(&db.reagents);
                (Color::srgb(r, g, b), 14_000.0 * glow, range.max(1.0))
            })
        };
        match (wanted, existing) {
            (Some((color, intensity, range)), Some(light)) => {
                if let Ok(mut light) = lights.get_mut(light) {
                    light.color = color;
                    light.intensity = intensity;
                    light.range = range;
                }
            }
            (Some((color, intensity, range)), None) => {
                commands.spawn((
                    PointLight {
                        color,
                        intensity,
                        range,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(0.0, 0.35, 0.0),
                    PuddleLight,
                    ChildOf(entity),
                ));
            }
            (None, Some(light)) => commands.entity(light).despawn(),
            (None, None) => {}
        }
    }
}

/// Incandescence of a spill at `kelvin`: nothing below a dull red heat, then
/// red, orange and nearly white. Slag left by thermite cools back down
/// through the same ramp, and thermite being heated toward ignition visibly
/// warms first.
fn heat_glow(kelvin: f32) -> LinearRgba {
    let t = ((kelvin - 650.0) / 900.0).clamp(0.0, 1.0);
    if t <= 0.0 {
        return LinearRgba::BLACK;
    }
    let (red, green, blue) = if t < 0.5 {
        let k = t / 0.5;
        (1.0, 0.12 + 0.33 * k, 0.02 + 0.06 * k)
    } else {
        let k = (t - 0.5) / 0.5;
        (1.0, 0.45 + 0.40 * k, 0.08 + 0.52 * k)
    };
    let strength = 0.4 + t * 2.6;
    LinearRgba::new(red * strength, green * strength, blue * strength, 1.0)
}

fn horizontal_distance(left: Vec3, right: Vec3) -> f32 {
    Vec2::new(left.x - right.x, left.z - right.z).length()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crew::CrewPhase;
    use std::time::Duration;

    fn chemistry() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .expect("chemistry data should load"),
        )
    }

    fn solution(db: &ChemDb, reagent: &str, amount: i32) -> Solution {
        let mut solution = Solution::unbounded();
        let id = db.reagent(reagent);
        let _ = solution.add_profiled(id, Units::whole(amount), 1.0, db.reagents.get(id).ph);
        solution
    }

    fn solution_at_purity(db: &ChemDb, reagent: &str, amount: i32, purity: f32) -> Solution {
        let mut solution = Solution::unbounded();
        let id = db.reagent(reagent);
        let _ = solution.add_profiled(id, Units::whole(amount), purity, db.reagents.get(id).ph);
        solution
    }

    #[test]
    fn puddle_radius_grows_but_is_bounded() {
        assert_eq!(radius_for(Units::ZERO), MIN_RADIUS);
        assert!(radius_for(Units::whole(40)) > radius_for(Units::whole(5)));
        assert_eq!(radius_for(Units::whole(10_000)), MAX_RADIUS);
    }

    #[test]
    fn chemical_foam_expands_while_preserving_payload_quality_and_owner() {
        let db = chemistry();
        let mut app = App::new();
        let owner = app.world_mut().spawn_empty().id();
        let mut payload = solution(&db, "chemical_foam", 10);
        let cyanide = db.reagent("cyanide");
        assert!(payload
            .add_profiled(cyanide, Units::whole(5), 0.60, db.reagents.get(cyanide).ph,)
            .is_zero());
        let foam = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(payload, Some(owner)),
                Transform::default(),
            ))
            .id();
        app.insert_resource(db)
            .add_systems(Update, initialize_puddle_profile);

        app.update();

        let puddle = app.world().get::<ChemicalPuddle>(foam).unwrap();
        assert!((puddle.radius - 3.0).abs() < 0.001);
        assert_eq!(puddle.owner, Some(owner));
        assert!((puddle.solution.purity_of(cyanide) - 0.60).abs() < 0.001);
        assert!(app.world().get::<crate::lab::Solid>(foam).is_none());
    }

    #[test]
    fn metal_foam_forms_a_temporary_solid_barrier() {
        let db = chemistry();
        let mut app = App::new();
        let foam = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "metal_foam", 10), None),
                Transform::default(),
            ))
            .id();
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_systems(Update, (initialize_puddle_profile, age_puddles).chain());

        app.update();
        let puddle = app.world().get::<ChemicalPuddle>(foam).unwrap();
        assert!(puddle.foam_solid);
        assert!((puddle.foam_radius - 2.2).abs() < 0.001);
        assert!(app.world().get::<crate::lab::Solid>(foam).is_some());

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(37.0));
        app.update();
        assert!(
            app.world().get_entity(foam).is_err(),
            "the temporary material and its collision disappear together"
        );
    }

    #[test]
    fn carbon_dioxide_extinguishes_bodies_and_nearby_chemical_fire() {
        let db = chemistry();
        let mut app = App::new();
        let mut burning = ChemicalPuddle::from_solution(solution(&db, "oil", 10), None);
        burning.ignited = true;
        burning.ignition_intensity = 2.0;
        burning.solution.temperature.0 = 700.0;
        let fire = app
            .world_mut()
            .spawn((burning, Transform::from_xyz(1.0, 0.0, 0.0)))
            .id();
        let mut blood = Bloodstream::default();
        blood.0.add_status(StatusKind::Burning, 7.0, 2.0);
        let body = app
            .world_mut()
            .spawn((Transform::from_xyz(-1.0, 0.0, 0.0), blood))
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "carbon_dioxide", 10), None),
            Transform::default(),
        ));
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_message::<crate::machines::ReactionsFired>()
            .add_systems(Update, (extinguish_with_new_puddles, react_puddles).chain());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));

        app.update();

        let cooled = app.world().get::<ChemicalPuddle>(fire).unwrap();
        assert!(!cooled.ignited);
        assert_eq!(cooled.solution.total_volume(), Units::whole(10));
        assert!(app
            .world_mut()
            .resource_mut::<Messages<crate::machines::ReactionsFired>>()
            .drain()
            .next()
            .is_none());
        assert_eq!(
            app.world()
                .get::<Bloodstream>(body)
                .unwrap()
                .0
                .status(StatusKind::Burning)
                .intensity,
            0.0
        );
    }

    fn film(solution: Solution, normal: Vec3) -> ChemicalPuddle {
        let mut film = ChemicalPuddle::from_solution(solution, None);
        film.normal = Some(normal);
        film
    }

    /// Straight overhead, so a floor spill's horizontal reach would put the
    /// fire right under it; a film reaches only its real (3 m) distance.
    #[test]
    fn an_extinguisher_film_on_the_ceiling_leaves_a_fire_beyond_its_reach_alone() {
        let db = chemistry();
        let mut app = App::new();
        let mut burning = ChemicalPuddle::from_solution(solution(&db, "oil", 10), None);
        burning.ignited = true;
        burning.ignition_intensity = 2.0;
        let fire = app.world_mut().spawn((burning, Transform::default())).id();
        app.world_mut().spawn((
            film(solution(&db, "carbon_dioxide", 10), Vec3::NEG_Y),
            Transform::from_xyz(0.0, 3.5, 0.0),
        ));
        app.insert_resource(db)
            .add_systems(Update, extinguish_with_new_puddles);
        app.update();
        assert!(app.world().get::<ChemicalPuddle>(fire).unwrap().ignited);
    }

    #[test]
    fn a_film_at_waist_height_is_nobody_s_footing() {
        let db = chemistry();
        let mut app = App::new();
        // Lube on a wall exactly at a crew member's root height: the height a
        // floor spill would have to be to count as underfoot.
        let spill = app
            .world_mut()
            .spawn((
                film(solution(&db, "space_lube", 20), Vec3::Z),
                Transform::from_xyz(0.0, crate::crew::BODY_OFFSET, 0.0),
            ))
            .id();
        let body = app
            .world_mut()
            .spawn((
                Transform::from_xyz(-0.2, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
            ))
            .id();
        app.insert_resource(db).init_resource::<Time>().add_systems(
            Update,
            (
                seat_puddles,
                initialize_puddle_profile,
                slip_bodies_in_puddles,
            )
                .chain(),
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(10));
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));
        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation
            .x += 0.3;
        app.update();
        assert!(!app
            .world()
            .get::<Bloodstream>(body)
            .unwrap()
            .0
            .knocked_down());
        assert_eq!(
            app.world().get::<Transform>(spill).unwrap().translation.y,
            crate::crew::BODY_OFFSET,
            "a film stays on its wall"
        );
    }

    #[test]
    fn a_floor_fire_climbs_onto_fuel_on_the_wall_and_across_it_but_not_to_the_ceiling() {
        let db = chemistry();
        let mut app = App::new();
        let mut burning = ChemicalPuddle::from_solution(solution(&db, "oil", 10), None);
        burning.ignited = true;
        app.world_mut().spawn((burning, Transform::default()));
        let mut spill = |normal: Vec3, at: Vec3| {
            app.world_mut()
                .spawn((
                    film(solution(&db, "oil", 10), normal),
                    Transform::from_translation(at),
                ))
                .id()
        };
        // Oil on the wall right behind the fire, then a streak above it.
        let wall = spill(Vec3::Z, Vec3::new(0.0, 0.9, -0.3));
        let higher = spill(Vec3::Z, Vec3::new(0.0, 2.0, -0.3));
        let ceiling = spill(Vec3::NEG_Y, Vec3::new(0.0, 2.6, 0.0));
        app.insert_resource(db).add_systems(
            Update,
            (initialize_puddle_profile, spread_puddle_ignition).chain(),
        );
        let lit = |app: &App, spill| app.world().get::<ChemicalPuddle>(spill).unwrap().ignited;

        app.update();
        assert!(lit(&app, wall), "flames lick the wall above the fire");
        assert!(
            !lit(&app, higher),
            "beyond the flames' reach until the wall burns"
        );
        app.update();
        assert!(lit(&app, higher), "fire runs up its own face");
        assert!(!lit(&app, ceiling));
    }

    #[test]
    fn a_burning_wall_film_scorches_whoever_stands_against_it() {
        let db = chemistry();
        let mut app = App::new();
        let mut burning = film(solution(&db, "oil", 10), Vec3::Z);
        burning.ignited = true;
        app.world_mut()
            .spawn((burning, Transform::from_xyz(0.0, 1.2, 0.0)));
        let mut body = |z: f32| {
            app.world_mut()
                .spawn((
                    Transform::from_xyz(0.0, crate::crew::BODY_OFFSET, z),
                    Body::default(),
                    Bloodstream::default(),
                ))
                .id()
        };
        let near = body(0.5);
        let far = body(3.0);
        let mut clock = MetabolismClock::default();
        clock
            .0
            .tick(Duration::from_secs_f32(chem_sim::body::TICK_SECONDS));
        app.insert_resource(db)
            .insert_resource(clock)
            .add_message::<ChemicalExposure>()
            .add_systems(Update, expose_bodies_to_puddles);
        app.update();
        let burning = |body| {
            app.world()
                .get::<Bloodstream>(body)
                .unwrap()
                .0
                .status(StatusKind::Burning)
                .remaining
        };
        assert!(burning(near) > 0.0);
        assert_eq!(burning(far), 0.0);
    }

    #[test]
    fn acid_etches_the_face_it_lands_on_once_per_patch() {
        let db = chemistry();
        let mut app = App::new();
        let shot = solution(&db, "sulphuric_acid", 10);
        let acid = |app: &mut App, x: f32| {
            app.world_mut().spawn((
                film(shot.clone(), Vec3::X),
                Transform::from_xyz(x, 1.0, 0.0),
            ));
        };
        acid(&mut app, 0.0);
        acid(&mut app, 0.0);
        app.insert_resource(db)
            .add_systems(Update, affect_world_with_new_puddles);
        app.update();
        acid(&mut app, 0.05);
        app.update();
        let world = app.world_mut();
        let marks: Vec<_> = world
            .query::<(&Transform, &FloorResidue)>()
            .iter(world)
            .map(|(at, mark)| (at.translation, *mark))
            .collect();
        assert_eq!(marks.len(), 1, "repeat shots on one patch etch it once");
        assert_eq!(marks[0].1.kind, ResidueKind::Etched);
        assert_eq!(marks[0].1.normal, Some(Vec3::X));
        assert!((marks[0].0.x + FILM_LIFT).abs() < 1e-4, "on the wall face");
    }

    #[test]
    fn cleaner_lifts_soot_off_a_wall_but_never_an_etch() {
        let db = chemistry();
        let mut app = App::new();
        let mut mark = |kind| {
            app.world_mut()
                .spawn((
                    FloorResidue {
                        kind,
                        radius: 0.5,
                        normal: Some(Vec3::X),
                    },
                    Transform::from_xyz(0.0, 1.0, 0.0),
                ))
                .id()
        };
        let soot = mark(ResidueKind::BurnMark);
        let etch = mark(ResidueKind::Etched);
        app.world_mut().spawn((
            film(solution(&db, "space_cleaner", 10), Vec3::X),
            Transform::from_xyz(0.0, 1.0, 0.3),
        ));
        app.insert_resource(db)
            .add_systems(Update, clean_with_new_puddles);
        app.update();
        assert!(app.world().get_entity(soot).is_err());
        assert!(app.world().get_entity(etch).is_ok());
    }

    #[test]
    fn horizontal_distance_ignores_body_height() {
        assert_eq!(
            horizontal_distance(Vec3::new(1.0, 0.0, 2.0), Vec3::new(1.0, 9.0, 2.0)),
            0.0
        );
    }

    #[test]
    fn active_orders_authorize_only_clean_matching_doses() {
        let db = chemistry();
        let bicaridine = db.reagent("bicaridine");
        let order = Order {
            reagent: bicaridine,
            specific: true,
            minimum_purity: 0.0,
            amount: Units::whole(15),
            plea: String::new(),
            patience: 30.0,
            waited: 0.0,
            remedy: None,
            preferred_form: None,
        };
        let clean = solution(&db, "bicaridine", 5);
        assert!(order_authorizes_dose(
            &clean,
            &order,
            OrderKind::Normal,
            &db,
        ));

        let mut contaminated = clean;
        let _ = contaminated.add(db.reagent("sulphuric_acid"), Units::whole(1));
        assert!(!order_authorizes_dose(
            &contaminated,
            &order,
            OrderKind::Normal,
            &db,
        ));
    }

    #[test]
    fn unrelated_medicine_is_not_tolerated_as_helpful_first_aid() {
        let db = chemistry();
        let mut body = Body::default();
        body.0.damage.brute = Units::whole(20);
        let blood = Bloodstream::default();

        let wrong_treatment = assess_exposure(
            &solution(&db, "kelotane", 5),
            Route::Touched,
            &body,
            &blood,
            &db,
        );
        assert!(
            !wrong_treatment.helpful,
            "burn medicine does not address isolated brute trauma",
        );

        let matching_treatment = assess_exposure(
            &solution(&db, "bicaridine", 5),
            Route::Touched,
            &body,
            &blood,
            &db,
        );
        assert!(matching_treatment.helpful);
    }

    /// Falsified by counting a medicine's side effect as harm: every tier
    /// with one (helbital, libital, hercuri...) failed at the bedside.
    #[test]
    fn a_medicine_with_a_side_effect_is_still_clean_help() {
        let db = chemistry();
        let mut body = Body::default();
        body.0.damage.brute = Units::whole(20);
        let dose = assess_exposure(
            &solution(&db, "helbital", 10),
            Route::Injected,
            &body,
            &Bloodstream::default(),
            &db,
        );
        assert!(dose.helpful && !dose.harmful && !dose.overdose);
    }

    #[test]
    fn penthrite_is_recognized_as_critical_care_and_as_a_hazard() {
        let db = chemistry();
        let blood = Bloodstream::default();
        let dose = solution(&db, "penthrite", 5);

        let healthy = assess_exposure(&dose, Route::Injected, &Body::default(), &blood, &db);
        assert!(!healthy.helpful);
        assert!(
            healthy.harmful,
            "its explosive classification remains visible"
        );

        let mut critical = Body::default();
        critical.0.damage = chem_sim::Damage {
            brute: Units::whole(20),
            burn: Units::whole(20),
            toxin: Units::whole(20),
            oxygen: Units::whole(20),
        };
        let assessment = assess_exposure(&dose, Route::Injected, &critical, &blood, &db);
        assert!(assessment.helpful);
        assert!(assessment.harmful);
    }

    #[test]
    fn overlapping_puddles_merge_without_losing_chemistry() {
        let db = chemistry();
        let mut app = App::new();
        app.insert_resource(chemistry())
            .add_systems(Update, merge_puddles);
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "water", 10), None),
            Transform::default(),
        ));
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "sugar", 5), None),
            Transform::from_xyz(0.1, 0.0, 0.0),
        ));

        app.update();

        let puddles: Vec<_> = app
            .world_mut()
            .query::<&ChemicalPuddle>()
            .iter(app.world())
            .collect();
        assert_eq!(puddles.len(), 1);
        assert_eq!(puddles[0].solution.total_volume(), Units::whole(15));
    }

    #[test]
    fn touching_puddles_merge_only_when_their_chemistry_reacts() {
        for (left_key, right_key, merges) in [("potassium", "water", true), ("oil", "oil", false)] {
            let db = chemistry();
            let mut app = App::new();
            app.insert_resource(chemistry())
                .add_systems(Update, merge_puddles);
            let left = ChemicalPuddle::from_solution(solution(&db, left_key, 10), None);
            let right = ChemicalPuddle::from_solution(solution(&db, right_key, 10), None);
            let distance = left.radius + right.radius - 0.02;
            assert!(
                distance > left.radius.max(right.radius),
                "fixture must sit in the touching-but-not-on-top band",
            );
            app.world_mut().spawn((left, Transform::default()));
            app.world_mut()
                .spawn((right, Transform::from_xyz(distance, 0.0, 0.0)));

            app.update();

            let count = app
                .world_mut()
                .query::<&ChemicalPuddle>()
                .iter(app.world())
                .count();
            assert_eq!(
                count,
                if merges { 1 } else { 2 },
                "{left_key} + {right_key}"
            );
        }
    }

    #[test]
    fn a_poured_fuel_line_stays_a_line_and_carries_fire() {
        let db = chemistry();
        let mut app = App::new();
        let ends: Vec<Entity> = (0..4)
            .map(|step| {
                app.world_mut()
                    .spawn((
                        ChemicalPuddle::from_solution(solution(&db, "oil", 10), None),
                        Transform::from_xyz(step as f32 * 0.8, 0.0, 0.0),
                    ))
                    .id()
            })
            .collect();
        app.insert_resource(db).init_resource::<Time>().add_systems(
            Update,
            (
                initialize_puddle_profile,
                merge_puddles,
                spread_puddle_ignition,
                age_puddles,
            )
                .chain(),
        );
        app.update();
        // Left long enough that the old countdown would have expired the fuel.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(30.0));
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::ZERO);
        app.world_mut()
            .get_mut::<ChemicalPuddle>(ends[0])
            .unwrap()
            .ignited = true;
        for _ in 0..4 {
            app.update();
        }
        assert!(ends
            .iter()
            .all(|end| app.world().get::<ChemicalPuddle>(*end).unwrap().ignited));
    }

    #[test]
    fn mixed_attribution_becomes_unknown_when_puddles_merge() {
        let db = chemistry();
        let mut app = App::new();
        app.insert_resource(chemistry())
            .add_systems(Update, merge_puddles);
        let owner = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "water", 10), Some(owner)),
            Transform::default(),
        ));
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "sugar", 10), None),
            Transform::from_xyz(0.1, 0.0, 0.0),
        ));

        app.update();

        let mut query = app.world_mut().query::<&ChemicalPuddle>();
        assert_eq!(query.single(app.world()).unwrap().owner, None);
    }

    #[test]
    fn chill_scales_with_the_cold_reagent_not_the_whole_mixture() {
        let db = chemistry();
        let mut mixed = Solution::unbounded();
        let _ = mixed.add(db.reagent("water"), Units::whole(99));
        let _ = mixed.add(db.reagent("cryostylane"), Units::whole(1));
        mixed.temperature.0 = 300.0;
        let puddle = ChemicalPuddle::from_solution(mixed, None);

        let mut app = App::new();
        let puddle = app.world_mut().spawn((puddle, Transform::default())).id();
        app.insert_resource(db)
            .add_systems(Update, initialize_puddle_profile);
        app.update();

        assert_eq!(
            app.world()
                .get::<ChemicalPuddle>(puddle)
                .unwrap()
                .solution
                .temperature
                .0,
            297.0,
        );
    }

    #[test]
    fn space_cleaner_removes_an_overlapping_spill() {
        let db = chemistry();
        let mut app = App::new();
        let residue = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "oil", 20), None),
                Transform::default(),
            ))
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "space_cleaner", 10), None),
            Transform::from_xyz(0.2, 0.0, 0.0),
        ));
        app.insert_resource(db).add_systems(
            Update,
            (initialize_puddle_profile, clean_with_new_puddles).chain(),
        );

        app.update();

        let residue = app.world().get::<ChemicalPuddle>(residue).unwrap();
        assert!(residue.solution.is_empty());
        assert!(residue.remaining < FUEL_LIFETIME);
    }

    #[test]
    fn impure_cleaner_has_proportionally_less_world_strength() {
        let db = chemistry();
        let oil = db.reagent("oil");
        let mut app = App::new();
        let residue = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "oil", 20), None),
                Transform::default(),
            ))
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution_at_purity(&db, "space_cleaner", 10, 0.25), None),
            Transform::from_xyz(0.2, 0.0, 0.0),
        ));
        app.insert_resource(db).add_systems(
            Update,
            (initialize_puddle_profile, clean_with_new_puddles).chain(),
        );

        app.update();

        assert_eq!(
            app.world()
                .get::<ChemicalPuddle>(residue)
                .unwrap()
                .solution
                .volume_of(oil),
            Units::whole(14),
        );
    }

    #[test]
    fn cleaner_cannot_merge_into_and_increase_persistent_residue() {
        let db = chemistry();
        let oil = db.reagent("oil");
        let cleaner = db.reagent("space_cleaner");
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "oil", 50), None),
            Transform::default(),
        ));
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "space_cleaner", 10), None),
            Transform::from_xyz(0.2, 0.0, 0.0),
        ));
        app.insert_resource(db).init_resource::<Time>().add_systems(
            Update,
            (
                initialize_puddle_profile,
                clean_with_new_puddles,
                merge_puddles,
                age_puddles,
            )
                .chain(),
        );

        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(3.1));
        app.update();

        let puddles: Vec<_> = app
            .world_mut()
            .query::<&ChemicalPuddle>()
            .iter(app.world())
            .collect();
        assert_eq!(puddles.len(), 1);
        assert!(puddles[0].solution.volume_of(oil) <= Units::whole(26));
        assert_eq!(puddles[0].solution.volume_of(cleaner), Units::ZERO);
        assert!(puddles[0].solution.total_volume() <= Units::whole(26));
    }

    #[test]
    fn flame_deterministically_ignites_overlapping_fuel() {
        let db = chemistry();
        let mut app = App::new();
        let fuel = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "oil", 10), None),
                Transform::default(),
            ))
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "phlogiston", 10), None),
            Transform::from_xyz(0.2, 0.0, 0.0),
        ));
        app.insert_resource(db).add_systems(
            Update,
            (initialize_puddle_profile, spread_puddle_ignition).chain(),
        );

        app.update();

        assert!(app.world().get::<ChemicalPuddle>(fuel).unwrap().ignited);
    }

    #[test]
    fn flash_powder_blinds_bodies_in_its_real_radius() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "flash_powder", 5), None),
            Transform::default(),
        ));
        let target = app
            .world_mut()
            .spawn((Transform::from_xyz(3.5, 0.0, 0.0), Bloodstream::default()))
            .id();
        app.insert_resource(db)
            .add_systems(Update, affect_world_with_new_puddles);

        app.update();

        assert!(
            app.world()
                .get::<Bloodstream>(target)
                .unwrap()
                .0
                .status(StatusKind::Blurred)
                .remaining
                > 0.0
        );
    }

    #[test]
    fn impure_flash_powder_has_a_smaller_effective_radius() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution_at_purity(&db, "flash_powder", 5, 0.25), None),
            Transform::default(),
        ));
        let target = app
            .world_mut()
            .spawn((Transform::from_xyz(3.5, 0.0, 0.0), Bloodstream::default()))
            .id();
        app.insert_resource(db)
            .add_systems(Update, affect_world_with_new_puddles);

        app.update();

        assert_eq!(
            app.world()
                .get::<Bloodstream>(target)
                .unwrap()
                .0
                .status(StatusKind::Blurred)
                .remaining,
            0.0,
        );
    }

    #[test]
    fn spilled_thermite_is_inert_until_heated() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "thermite", 10), None),
            Transform::default(),
        ));
        let door = app
            .world_mut()
            .spawn((
                crate::door::Door {
                    open: false,
                    bridge_id: "test.door".into(),
                    along_x: true,
                    skin: crate::door::DoorSkin::Maintenance,
                    disabled_for: 0.0,
                },
                Transform::from_xyz(0.4, 0.0, 0.0),
            ))
            .id();
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_message::<crate::machines::ReactionsFired>()
            .add_systems(
                Update,
                (
                    initialize_puddle_profile,
                    affect_world_with_new_puddles,
                    react_puddles,
                )
                    .chain(),
            );

        for _ in 0..30 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(100));
            app.update();
        }

        assert!(app.world().get::<crate::door::Corroded>(door).is_none());
        let mut puddles = app.world_mut().query::<&ChemicalPuddle>();
        assert!(!puddles.single(app.world()).unwrap().ignited);
    }

    #[test]
    fn fire_beside_thermite_lights_it_and_the_slag_dissolves_the_locker() {
        let db = chemistry();
        let slag = db.reagent("slag");
        let mut app = App::new();
        let thermite = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "thermite", 10), None),
                Transform::default(),
            ))
            .id();
        // Touching, not on top: the fire has to cross by heat.
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "phlogiston", 10), None),
            Transform::from_xyz(-0.9, 0.0, 0.0),
        ));
        let locker = app
            .world_mut()
            .spawn((
                crate::machines::Machine::new(crate::machines::MachineKind::Locker),
                Transform::from_xyz(0.4, 0.0, 0.0),
                Visibility::default(),
                crate::lab::Solid {
                    half_extents: Vec3::splat(0.3),
                },
                crate::interaction::Interactable::new("Storage Locker"),
            ))
            .id();
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_message::<crate::machines::ReactionsFired>()
            .add_systems(
                Update,
                (
                    mark_reactive_station_props,
                    initialize_puddle_profile,
                    affect_world_with_new_puddles,
                    finish_activations,
                    react_puddles,
                    present_corroded_props,
                )
                    .chain(),
            );

        let mut lit_after = None;
        for step in 0..60 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(100));
            app.update();
            if lit_after.is_none() && app.world().get::<ChemicalPuddle>(thermite).unwrap().ignited {
                lit_after = Some(step);
            }
        }

        let lit_after = lit_after.expect("the neighbouring fire heats thermite until it lights");
        assert!(lit_after > 2, "heat takes a moment to cross, like a fuse");
        assert!(app
            .world()
            .get::<ChemicalPuddle>(thermite)
            .unwrap()
            .solution
            .volume_of(slag)
            .is_positive());
        assert!(app.world().get::<crate::lab::Solid>(locker).is_none());
        assert_eq!(
            *app.world().get::<Visibility>(locker).unwrap(),
            Visibility::Hidden
        );
    }

    /// Spills `reagent`, then moves a body across it at `speed` for one
    /// 0.1s frame. Returns whether it went down and what it let go of.
    fn cross_spill(reagent: &str, speed: f32) -> (bool, bool) {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, reagent, 20), None),
            Transform::default(),
        ));
        let body = app
            .world_mut()
            .spawn((
                // A crew member: root at body centre, as `walk_route` keeps it.
                Transform::from_xyz(-0.2, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
            ))
            .id();
        let beaker = app.world_mut().spawn(crate::containers::HeldBy(body)).id();
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: -10.0,
                max_x: 10.0,
                min_z: -10.0,
                max_z: 10.0,
            },
            None,
        );
        app.insert_resource(areas)
            .insert_resource(db)
            .init_resource::<Time>()
            .add_systems(
                Update,
                (
                    initialize_puddle_profile,
                    slip_bodies_in_puddles,
                    crate::body::drop_items_when_knocked_down,
                )
                    .chain(),
            );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(10));
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));
        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation
            .x += speed * 0.1;
        app.update();
        let down = app
            .world()
            .get::<Bloodstream>(body)
            .unwrap()
            .0
            .knocked_down();
        let dropped = app
            .world()
            .get::<crate::containers::HeldBy>(beaker)
            .is_none();
        assert!(
            (app.world().get::<Transform>(body).unwrap().translation.y - crate::crew::BODY_OFFSET)
                .abs()
                < 0.001,
            "a floor slide must not raise an NPC to player eye height"
        );
        (down, dropped)
    }

    #[test]
    fn lube_floors_a_walker_and_takes_what_they_carry() {
        assert_eq!(cross_spill("space_lube", 3.0), (true, true));
        assert_eq!(
            cross_spill("space_lube", 0.0),
            (false, false),
            "standing still is safe"
        );
    }

    #[test]
    fn a_wet_floor_only_catches_a_runner() {
        assert!(!cross_spill("water", 3.0).0);
        assert!(cross_spill("water", 6.5).0);
    }

    #[test]
    fn a_slip_is_not_a_medical_case() {
        let mut blood = Bloodstream::default();
        blood.0.add_status(StatusKind::KnockedDown, 2.0, 1.0);
        assert!(blood.0.knocked_down());
        assert!(!crate::crew::wants_medical_attention(
            &Body::default(),
            Some(&blood)
        ));
        assert_eq!(blood.0.movement_multiplier(), 0.0);
    }

    /// Lays spills, puts one body at `body_at`, and runs one lingering beat.
    fn one_beat(spills: &[(&str, Vec3)], body_at: Vec3) -> Bloodstream {
        let db = chemistry();
        let mut app = App::new();
        for (reagent, at) in spills {
            app.world_mut().spawn((
                ChemicalPuddle::from_solution(solution(&db, reagent, 10), None),
                Transform::from_translation(*at),
            ));
        }
        let body = app
            .world_mut()
            .spawn((
                Transform::from_translation(body_at + Vec3::Y * crate::crew::BODY_OFFSET),
                Body::default(),
                Bloodstream::default(),
            ))
            .id();
        let mut clock = MetabolismClock::default();
        clock
            .0
            .tick(Duration::from_secs_f32(chem_sim::body::TICK_SECONDS));
        app.insert_resource(db)
            .insert_resource(clock)
            .add_systems(Update, apply_lingering_effects);
        app.update();
        app.world_mut()
            .entity_mut(body)
            .take::<Bloodstream>()
            .unwrap()
    }

    #[test]
    fn radium_irradiates_bystanders_without_dosing_them() {
        let near = one_beat(&[("radium", Vec3::ZERO)], Vec3::new(2.0, 0.0, 0.0));
        assert!(near.0.status(StatusKind::Irradiated).intensity > 0.0);
        assert!(near.0.blood.is_empty() && near.0.stomach.is_empty());
        let far = one_beat(&[("radium", Vec3::ZERO)], Vec3::new(4.0, 0.0, 0.0));
        assert_eq!(far.0.status(StatusKind::Irradiated).intensity, 0.0);
    }

    #[test]
    fn current_runs_through_touching_water_but_not_dry_floor() {
        let wet = one_beat(
            &[("teslium", Vec3::ZERO), ("water", Vec3::new(0.9, 0.0, 0.0))],
            Vec3::new(1.1, 0.0, 0.0),
        );
        assert!(wet.0.knocked_down() || wet.0.status(StatusKind::Unsteady).intensity > 0.0);
        let dry = one_beat(
            &[("teslium", Vec3::ZERO), ("oil", Vec3::new(0.9, 0.0, 0.0))],
            Vec3::new(1.1, 0.0, 0.0),
        );
        assert!(!dry.0.knocked_down() && dry.0.status(StatusKind::Unsteady).intensity == 0.0);
    }

    #[test]
    fn cryostylane_beside_a_wet_floor_freezes_it_into_slick_ice() {
        let db = chemistry();
        let ice = db.reagent("ice");
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "cryostylane", 20), None),
            Transform::default(),
        ));
        let wet = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "water", 10), None),
                Transform::from_xyz(1.0, 0.0, 0.0),
            ))
            .id();
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_message::<crate::machines::ReactionsFired>()
            .add_systems(
                Update,
                (initialize_puddle_profile, finish_activations, react_puddles).chain(),
            );
        for _ in 0..80 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(100));
            app.update();
        }
        let floor = app.world().get::<ChemicalPuddle>(wet).unwrap();
        assert!(floor.solution.volume_of(ice).is_positive());
        assert!(
            floor.slip_strength >= 1.0,
            "ice floors walkers, not just runners"
        );
    }

    /// The real plugin, in the Playing state, so a query conflict in any
    /// spill system panics here instead of on the first frame of a shift.
    #[test]
    fn the_spill_schedule_builds_without_query_conflicts() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::state::app::StatesPlugin,
            AssetPlugin::default(),
        ))
        .init_state::<crate::AppState>()
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<StandardMaterial>>()
        .add_message::<crate::machines::ReactionsFired>()
        .insert_resource(chemistry())
        .init_resource::<MetabolismClock>()
        .add_plugins(ChemWorldPlugin);
        app.world_mut()
            .resource_mut::<NextState<crate::AppState>>()
            .set(crate::AppState::Playing);
        app.update();
        app.update();
    }

    #[test]
    fn npcs_steer_clear_of_dangerous_spills_but_not_water_or_medicine() {
        let db = chemistry();
        let spill = |key: &str| ChemicalPuddle::from_solution(solution(&db, key, 10), None);
        assert!(hazard_extent(&spill("water"), &db).is_none());
        assert!(hazard_extent(&spill("bicaridine"), &db).is_none());
        assert!(hazard_extent(&spill("sulphuric_acid"), &db).is_some());
        let mut lube = spill("space_lube");
        lube.slip_strength = 2.5;
        assert!(hazard_extent(&lube, &db).is_some());
        let radium = spill("radium");
        assert!(
            hazard_extent(&radium, &db).unwrap() > radium.radius,
            "radiation is avoided from further away than the spill's edge"
        );
    }

    #[test]
    fn crew_complain_once_about_a_chemists_abandoned_spill() {
        let db = chemistry();
        let mut app = App::new();
        app.insert_resource(chemistry())
            .init_resource::<Shift>()
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .add_systems(Update, complain_about_mess);
        let chemist = app
            .world_mut()
            .spawn(Chemist {
                client: ClientId::Server,
            })
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "oil", 10), Some(chemist)),
            Transform::default(),
        ));
        // Nobody made this one; it must never be blamed on Chemistry.
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "oil", 10), None),
            Transform::from_xyz(0.5, 0.0, 0.0),
        ));
        app.world_mut().spawn((
            CrewMember {
                name: "Passer-by".to_string(),
                role: "Engineering".to_string(),
            },
            Transform::from_xyz(1.0, crate::crew::BODY_OFFSET, 0.0),
        ));
        let before = app
            .world()
            .resource::<Shift>()
            .standing(Department::Engineering);

        app.update();
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Engineering),
            before,
            "a fresh spill is not yet a mess"
        );
        for _ in 0..3 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(MESS_GRACE));
            app.update();
        }

        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Engineering),
            before - 1,
            "one complaint, for the chemist's spill only"
        );
    }

    #[test]
    fn absorbent_smothers_a_fire_but_weak_bleach_does_not() {
        for (cleaner, smothers) in [("absorbent_powder", true), ("hydrogen_peroxide", false)] {
            let db = chemistry();
            let mut app = App::new();
            let mut burning = ChemicalPuddle::from_solution(solution(&db, "oil", 40), None);
            burning.ignited = true;
            let fire = app.world_mut().spawn((burning, Transform::default())).id();
            app.world_mut().spawn((
                ChemicalPuddle::from_solution(solution(&db, cleaner, 10), None),
                Transform::from_xyz(0.2, 0.0, 0.0),
            ));
            app.insert_resource(db).add_systems(
                Update,
                (initialize_puddle_profile, clean_with_new_puddles).chain(),
            );
            app.update();
            assert_eq!(
                !app.world().get::<ChemicalPuddle>(fire).unwrap().ignited,
                smothers,
                "{cleaner}"
            );
        }
    }

    #[test]
    fn weak_bleach_corrosion_does_not_dissolve_a_station_prop() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "hydrogen_peroxide", 10), None),
            Transform::default(),
        ));
        let locker = app
            .world_mut()
            .spawn((
                crate::machines::Machine::new(crate::machines::MachineKind::Locker),
                Transform::from_xyz(0.4, 0.0, 0.0),
                Visibility::default(),
                crate::lab::Solid {
                    half_extents: Vec3::splat(0.5),
                },
                crate::interaction::Interactable::new("Storage Locker"),
            ))
            .id();
        app.insert_resource(db).add_systems(
            Update,
            (
                mark_reactive_station_props,
                affect_world_with_new_puddles,
                present_corroded_props,
            )
                .chain(),
        );

        app.update();

        assert_eq!(
            app.world()
                .get::<crate::door::Corroded>(locker)
                .unwrap()
                .strength,
            0.4,
        );
        assert!(app.world().get::<crate::lab::Solid>(locker).is_some());
        assert!(app
            .world()
            .get::<crate::interaction::Interactable>(locker)
            .is_some());
        assert_ne!(
            *app.world().get::<Visibility>(locker).unwrap(),
            Visibility::Hidden
        );
    }

    #[test]
    fn puddle_contact_is_attributed_and_uses_the_touch_route() {
        let db = chemistry();
        let mut app = App::new();
        let actor = app.world_mut().spawn_empty().id();
        let target = app
            .world_mut()
            .spawn((
                Transform::default(),
                Body::default(),
                Bloodstream::default(),
            ))
            .id();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "sulphuric_acid", 10), Some(actor)),
            Transform::default(),
        ));
        let mut clock = MetabolismClock::default();
        clock
            .0
            .tick(Duration::from_secs_f32(chem_sim::body::TICK_SECONDS));
        app.insert_resource(db)
            .insert_resource(clock)
            .add_message::<ChemicalExposure>()
            .add_systems(Update, expose_bodies_to_puddles);

        app.update();

        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, Some(actor));
        assert_eq!(records[0].target, target);
        assert_eq!(records[0].route, Route::Touched);
        assert!(records[0].harmful);
    }

    #[test]
    fn touch_doses_shrink_the_replicated_puddle_radius() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            Transform::default(),
            Body::default(),
            Bloodstream::default(),
        ));
        let puddle = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(solution(&db, "water", 40), None),
                Transform::default(),
            ))
            .id();
        let before = app.world().get::<ChemicalPuddle>(puddle).unwrap().radius;
        let mut clock = MetabolismClock::default();
        clock
            .0
            .tick(Duration::from_secs_f32(chem_sim::body::TICK_SECONDS));
        app.insert_resource(db)
            .insert_resource(clock)
            .add_message::<ChemicalExposure>()
            .add_systems(Update, expose_bodies_to_puddles);

        app.update();

        let puddle = app.world().get::<ChemicalPuddle>(puddle).unwrap();
        assert!(puddle.radius < before);
        assert_eq!(puddle.radius, radius_for(puddle.solution.total_volume()));
    }

    fn abuse_app(with_witness: bool) -> (App, Entity, Entity) {
        let db = chemistry();
        let mut app = App::new();
        app.insert_resource(db)
            .insert_resource(crate::lab::WalkableAreas::from_floor_plan())
            .init_resource::<Shift>()
            .init_resource::<crate::antagonist::SecuritySuspicion>()
            .init_resource::<RadioLog>()
            .add_message::<ChemicalExposure>()
            .add_message::<crate::combat::Assaulted>()
            .add_systems(Update, respond_to_unwanted_exposure);
        let actor = app.world_mut().spawn_empty().id();
        let victim = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Patient".to_string(),
                    role: "Engineering".to_string(),
                },
                CrewRoute::arrival(0.0),
                Transform::default(),
                Bloodstream::default(),
            ))
            .id();
        if with_witness {
            app.world_mut().spawn((
                CrewMember {
                    name: "Witness".to_string(),
                    role: "Service".to_string(),
                },
                Transform::from_xyz(0.5, 0.0, 0.0),
            ));
        }
        (app, actor, victim)
    }

    fn write_abuse(app: &mut App, actor: Entity, victim: Entity) {
        let dose = {
            let db = app.world().resource::<ChemDb>();
            solution(db, "sulphuric_acid", 10)
        };
        app.world_mut().write_message(ChemicalExposure {
            actor: Some(actor),
            target: victim,
            route: Route::Touched,
            source: ExposureSource::Direct,
            solution: dose,
            authorized: false,
            helpful: false,
            harmful: true,
            illicit: false,
            overdose: false,
        });
    }

    #[test]
    fn unwanted_harm_is_reported_once_and_costs_standing() {
        let (mut app, actor, victim) = abuse_app(false);
        write_abuse(&mut app, actor, victim);
        app.update();

        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            2
        );
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Engineering),
            -2
        );
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Security),
            0,
            "suspicion rises separately; Security standing is not a second penalty",
        );
        assert_eq!(app.world().resource::<RadioLog>().entries.len(), 1);
        assert_eq!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving
        );

        // The incident marker, rather than incidental route state, prevents a
        // continuing exposure from charging the station twice.
        write_abuse(&mut app, actor, victim);
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            2
        );
        assert_eq!(app.world().resource::<RadioLog>().entries.len(), 1);
    }

    #[test]
    fn a_hit_officer_reports_it_and_stays_to_fight() {
        let (mut app, actor, victim) = abuse_app(false);
        app.world_mut().get_mut::<CrewMember>(victim).unwrap().role = "Security".into();
        app.world_mut().write_message(crate::combat::Assaulted {
            actor,
            target: victim,
            armed: false,
        });
        app.update();

        assert_eq!(app.world().resource::<RadioLog>().entries.len(), 1);
        assert_ne!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving,
            "Security does not run from a punch"
        );
    }

    #[test]
    fn a_blow_is_reported_like_a_bad_dose() {
        let (mut app, actor, victim) = abuse_app(true);
        app.world_mut().write_message(crate::combat::Assaulted {
            actor,
            target: victim,
            armed: true,
        });
        app.update();

        // Armed is 3, witnessed is +1.
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            4
        );
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Engineering),
            -4
        );
        let radio = &app.world().resource::<RadioLog>().entries;
        assert_eq!(radio.len(), 1);
        assert!(
            radio[0].text.contains("assaulted with a weapon"),
            "{}",
            radio[0].text
        );
        assert_eq!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving
        );
    }

    #[test]
    fn unwanted_exposure_hands_a_utility_victim_to_one_scripted_route_owner() {
        let (mut app, actor, victim) = abuse_app(false);
        let mut control = crate::utility_ai::UtilityControlBundle::new(
            crate::utility_ai::UtilityAgent::new(91, 0),
        );
        control.locomotion = crate::utility_ai::LocomotionOwner::CrewRoute;
        app.world_mut().entity_mut(victim).insert(control);
        write_abuse(&mut app, actor, victim);

        app.update();

        assert_eq!(
            app.world().get::<crate::utility_ai::ControlOwner>(victim),
            Some(&crate::utility_ai::ControlOwner::ScriptedErrand),
        );
        assert_eq!(
            app.world()
                .get::<crate::utility_ai::LocomotionOwner>(victim),
            Some(&crate::utility_ai::LocomotionOwner::CrewRoute),
        );
        assert_eq!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving,
        );
    }

    #[test]
    fn a_same_room_witness_amplifies_the_response_once() {
        let (mut app, actor, victim) = abuse_app(true);
        write_abuse(&mut app, actor, victim);
        app.update();

        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            3
        );
        assert!(app
            .world()
            .resource::<RadioLog>()
            .entries
            .back()
            .unwrap()
            .text
            .contains("with witnesses"));
    }

    #[test]
    fn mute_toxin_blocks_an_isolated_victims_report_but_not_their_escape() {
        let (mut app, actor, victim) = abuse_app(false);
        app.world_mut()
            .get_mut::<Bloodstream>(victim)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Muted, 8.0, 1.5);
        write_abuse(&mut app, actor, victim);

        app.update();

        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            0,
        );
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
        assert!(app.world().resource::<Shift>().npc_standing.is_empty());
        assert_eq!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving,
            "silencing a victim must not make them ignore an attack",
        );
        assert!(app
            .world()
            .get::<ReportedChemicalIncident>(victim)
            .is_some());
    }

    #[test]
    fn a_witness_can_report_for_a_muted_victim() {
        let (mut app, actor, victim) = abuse_app(true);
        app.world_mut()
            .get_mut::<Bloodstream>(victim)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Muted, 8.0, 1.5);
        write_abuse(&mut app, actor, victim);

        app.update();

        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            3,
        );
        let report = &app
            .world()
            .resource::<RadioLog>()
            .entries
            .back()
            .unwrap()
            .text;
        assert!(report.contains("A witness reports Patient being"));
        assert!(report.contains("with witnesses"));
    }

    #[test]
    fn attributed_smoke_and_puddle_abuse_are_reported() {
        for (source, wording) in [
            (ExposureSource::Smoke, "chemical smoke"),
            (ExposureSource::Puddle, "chemical spill"),
        ] {
            let (mut app, actor, victim) = abuse_app(false);
            let dose = {
                let db = app.world().resource::<ChemDb>();
                solution(db, "sulphuric_acid", 10)
            };
            app.world_mut().write_message(ChemicalExposure {
                actor: Some(actor),
                target: victim,
                route: Route::Touched,
                source,
                solution: dose,
                authorized: false,
                helpful: false,
                harmful: true,
                illicit: false,
                overdose: false,
            });

            app.update();

            assert_eq!(
                app.world()
                    .resource::<crate::antagonist::SecuritySuspicion>()
                    .level(),
                2,
            );
            assert!(app
                .world()
                .resource::<RadioLog>()
                .entries
                .back()
                .unwrap()
                .text
                .contains(wording));
        }
    }

    #[test]
    fn harmless_air_or_puddles_wrong_nobody() {
        // Oxygen vented through Botany: unasked, attributed, and harmless.
        for (source, offence) in [
            (ExposureSource::Smoke, false),
            (ExposureSource::Puddle, false),
            (ExposureSource::Direct, true),
        ] {
            let (mut app, actor, victim) = abuse_app(false);
            let dose = {
                let db = app.world().resource::<ChemDb>();
                solution(db, "oxygen", 10)
            };
            app.world_mut().write_message(ChemicalExposure {
                actor: Some(actor),
                target: victim,
                route: Route::Inhaled,
                source,
                solution: dose,
                authorized: false,
                helpful: false,
                harmful: false,
                illicit: false,
                overdose: false,
            });
            app.update();
            let standing = app
                .world()
                .resource::<Shift>()
                .standing(Department::Engineering);
            assert_eq!(standing < 0, offence, "{source:?}: standing {standing}");
        }
    }

    #[test]
    fn an_unrelated_leaving_route_does_not_hide_a_new_incident() {
        let (mut app, actor, victim) = abuse_app(false);
        app.world_mut()
            .get_mut::<CrewRoute>(victim)
            .unwrap()
            .leave();
        write_abuse(&mut app, actor, victim);

        app.update();

        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            2,
        );
        assert_eq!(app.world().resource::<RadioLog>().entries.len(), 1);
    }

    #[test]
    fn helpful_non_overdose_treatment_is_tolerated_without_reward() {
        let (mut app, actor, victim) = abuse_app(true);
        let dose = {
            let db = app.world().resource::<ChemDb>();
            solution(db, "dylovene", 5)
        };
        app.world_mut().write_message(ChemicalExposure {
            actor: Some(actor),
            target: victim,
            route: Route::Touched,
            source: ExposureSource::Direct,
            solution: dose,
            authorized: false,
            helpful: true,
            harmful: false,
            illicit: false,
            overdose: false,
        });

        app.update();

        assert_ne!(
            app.world().get::<CrewRoute>(victim).unwrap().phase,
            CrewPhase::Leaving
        );
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            0
        );
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
        assert!(app.world().resource::<Shift>().npc_standing.is_empty());
    }
}
