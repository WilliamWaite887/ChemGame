//! Chemistry that has left the glassware.
//!
//! A spill is shared simulation state rather than a one-shot particle: it can
//! merge with another spill, dose somebody who walks through it, be cleaned,
//! ignite, and be seen by every connected player.  [`ChemicalExposure`] is
//! the matching audit trail for chemistry that reaches a body.  Body, smoke
//! and puddle systems all write the same record, so consent and station
//! consequences do not depend on which delivery mechanic happened to be used.

mod reactions;
use reactions::*;
use std::collections::HashSet;

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Category, ReagentEffect, Route, Solution, StatusKind, Units, WorldEffect};
use serde::{Deserialize, Serialize};

use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body, MetabolismClock};
use crate::chem_data::ChemDb;
use crate::crew::{CrewMember, CrewRoute};
use crate::net::is_authority;
use crate::orders::{Department, Order, OrderKind, Shift, Wanted};
use crate::player::Chemist;
use crate::radio::{RadioEntry, RadioLog};
use crate::AppState;

/// A deliberate hand transfer is ten units, but standing in a spill should be
/// a warning before it is a death sentence.
const PUDDLE_TOUCH_DOSE: Units = Units::whole(2);
const PUDDLE_LIFETIME: f32 = 50.0;
const MIN_RADIUS: f32 = 0.28;
const MAX_RADIUS: f32 = 1.35;
const MERGE_PADDING: f32 = 0.10;
const PROP_DISSOLVE_STRENGTH: f32 = 3.0;

fn emit_world_sfx(sounds: &mut Option<ResMut<Messages<EmitWorldSfx>>>, sound: Sfx, position: Vec3) {
    if let Some(sounds) = sounds {
        sounds.write(EmitWorldSfx::new(sound, position));
    }
}

pub struct ChemWorldPlugin;

impl Plugin for ChemWorldPlugin {
    fn build(&self, app: &mut App) {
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
                        react_puddles.before(crate::hazards::ReactionHazards),
                        expose_bodies_to_puddles,
                        age_puddles.after(crate::hazards::ReactionHazards),
                        respond_to_unwanted_exposure.run_if(crate::session::career_session),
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
    /// Remaining slippery-surface lifetime. Zero means ordinary footing.
    pub slippery: f32,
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
}

impl ChemicalPuddle {
    pub fn from_solution(solution: Solution, owner: Option<Entity>) -> Self {
        let radius = radius_for(solution.total_volume());
        Self {
            solution,
            radius,
            remaining: PUDDLE_LIFETIME,
            owner,
            ignited: false,
            slippery: 0.0,
            flammable_intensity: 0.0,
            flammable_remaining: 0.0,
            ignition_intensity: 0.0,
            chill_intensity: 0.0,
            foam_radius: 0.0,
            foam_height: 0.0,
            foam_solid: false,
            cleaner: false,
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
        assessment.harmful |= reagent.effects.iter().any(|effect| effect.is_harmful())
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
    match crate::orders::wanted_for(order, kind, db) {
        Wanted::Exact(wanted) => reagent == wanted,
        Wanted::Category(category) => db.reagents.get(reagent).categories.contains(&category),
    }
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

fn radius_for(volume: Units) -> f32 {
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
                    WorldEffect::Slippery { seconds } => {
                        puddle.slippery = puddle.slippery.max(seconds * purity);
                    }
                    WorldEffect::Flammable { intensity, seconds } => {
                        puddle.flammable_intensity =
                            puddle.flammable_intensity.max(intensity * purity);
                        puddle.flammable_remaining =
                            puddle.flammable_remaining.max(seconds * purity);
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
                    | WorldEffect::Extinguish { .. } => {}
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
            let payload = puddle.solution.clone();
            commands.spawn((
                crate::hazards::SmokeCloud {
                    radius: smoke_radius,
                    remaining: smoke_seconds,
                },
                crate::hazards::SmokePayload(payload),
                crate::hazards::SmokeOwner(puddle.owner),
                *transform,
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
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
    let sources: Vec<(Entity, Vec3, f32, f32)> = sets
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
                radius,
                seconds,
            ))
        })
        .collect();

    for (source, position, radius, seconds) in sources {
        for (entity, transform, mut puddle) in sets.p1().iter_mut() {
            if entity != source && horizontal_distance(position, transform.translation) <= radius {
                puddle.ignited = false;
                puddle.ignition_intensity = 0.0;
                // A game extinguisher removes the heat sustaining this fire;
                // otherwise the shared material step reignites it immediately.
                puddle.solution.temperature.0 = puddle.solution.temperature.0.min(293.15);
            }
        }
        for (transform, mut blood) in &mut bodies {
            if horizontal_distance(position, transform.translation) <= radius {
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
) {
    let cleaners: Vec<(Entity, Vec3, f32)> = sets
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
            (strength > 0.0).then_some((entity, transform.translation, strength))
        })
        .collect();

    for (cleaner, position, strength) in cleaners {
        let targets: Vec<Entity> = sets
            .p1()
            .iter()
            .filter_map(|(entity, transform, _)| {
                (entity != cleaner
                    && horizontal_distance(position, transform.translation)
                        <= 0.75 + strength * 0.35)
                    .then_some(entity)
            })
            .collect();
        for target in targets {
            if let Ok((_, _, mut puddle)) = sets.p1().get_mut(target) {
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
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for (transform, puddle, fresh) in &puddles {
        let active = fresh.map_or(&puddle.solution, |fresh| &fresh.0);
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
                            if horizontal_distance(
                                transform.translation,
                                door_transform.translation,
                            ) > radius
                            {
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
                            if horizontal_distance(
                                transform.translation,
                                prop_transform.translation,
                            ) > radius
                            {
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
                            if horizontal_distance(
                                transform.translation,
                                body_transform.translation,
                            ) <= radius
                            {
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
    let flames: Vec<(Entity, Vec3, f32)> = puddles
        .iter()
        .filter(|(_, _, puddle)| puddle.ignited)
        .map(|(entity, transform, puddle)| (entity, transform.translation, puddle.radius))
        .collect();
    if flames.is_empty() {
        return;
    }
    for (entity, transform, mut puddle) in &mut puddles {
        if puddle.ignited || puddle.flammable_remaining <= 0.0 {
            continue;
        }
        if flames.iter().any(|(source, position, radius)| {
            connected(*position, transform.translation, &solids, *source, entity)
                && horizontal_distance(*position, transform.translation)
                    <= *radius + puddle.radius + MERGE_PADDING
        }) {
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
    solids: Query<(Entity, &Transform, &crate::lab::Solid)>,
    mut puddles: Query<(Entity, &Transform, &mut ChemicalPuddle)>,
) {
    let mut snapshot: Vec<(Entity, Vec3, f32, bool)> = puddles
        .iter()
        .map(|(entity, transform, puddle)| {
            (entity, transform.translation, puddle.radius, puddle.cleaner)
        })
        .collect();
    snapshot.sort_by_key(|(entity, _, _, _)| entity.to_bits());
    let mut merged = HashSet::new();

    for (index, &(left, left_position, left_radius, left_cleaner)) in snapshot.iter().enumerate() {
        if merged.contains(&left) || left_cleaner {
            continue;
        }
        let Some(&(right, _, _, _)) =
            snapshot[index + 1..]
                .iter()
                .find(|(right, position, radius, cleaner)| {
                    !*cleaner
                        && !merged.contains(right)
                        && connected(left_position, *position, &solids, left, *right)
                        && horizontal_distance(left_position, *position)
                            <= left_radius + *radius + MERGE_PADDING
                })
        else {
            continue;
        };

        let Ok([(_, _, mut keep), (_, _, mut consume)]) = puddles.get_many_mut([left, right])
        else {
            continue;
        };
        let amount = consume.solution.total_volume();
        consume.solution.transfer_to(&mut keep.solution, amount);
        keep.radius = radius_for(keep.solution.total_volume());
        keep.remaining = keep.remaining.max(consume.remaining);
        keep.ignited |= consume.ignited;
        keep.slippery = keep.slippery.max(consume.slippery);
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
    }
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
        for (target, body_transform, mut body, mut blood) in &mut bodies {
            if (puddle_transform.translation.y
                - (body_transform.translation.y
                    - if chemists.contains(target) {
                        crate::player::EYE_HEIGHT
                    } else {
                        0.0
                    }))
            .abs()
                > 0.8
                || horizontal_distance(puddle_transform.translation, body_transform.translation)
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
            if puddle.slippery > 0.0 {
                blood.0.add_status(StatusKind::Unsteady, 3.0, 1.0);
            }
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

fn age_puddles(
    mut commands: Commands,
    time: Res<Time>,
    mut puddles: Query<(Entity, &mut ChemicalPuddle)>,
) {
    for (entity, mut puddle) in &mut puddles {
        puddle.remaining -= time.delta_secs();
        puddle.slippery = (puddle.slippery - time.delta_secs()).max(0.0);
        puddle.flammable_remaining = (puddle.flammable_remaining - time.delta_secs()).max(0.0);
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
) {
    let doses = exposures
        .read()
        .filter(|exposure| {
            !exposure.authorized
                && !(exposure.helpful
                    && !exposure.harmful
                    && !exposure.illicit
                    && !exposure.overdose)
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
        );
        // Knocked out by the very blow: nobody is calling this in themselves.
        let muted = blood.0.communication_suppression() >= 0.5
            || body.is_some_and(|body| body.0.collapsed);
        // An officer who is hit stays and fights; `combat::security` takes
        // them. Everyone else gets out.
        let stays =
            harm.blow && Department::from_role(&victim.role) == Some(Department::Security);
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
                    material.base_color = if puddle.ignited {
                        Color::srgba(1.0, 0.28, 0.04, 0.78)
                    } else {
                        Color::srgba(r, g, b, 0.58)
                    };
                    material.emissive = if puddle.ignited {
                        LinearRgba::new(2.0, 0.18, 0.01, 1.0)
                    } else {
                        LinearRgba::BLACK
                    };
                }
            }
        }
    }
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
        app.add_systems(Update, merge_puddles);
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
    fn puddles_merge_when_their_edges_overlap() {
        let db = chemistry();
        let mut app = App::new();
        app.add_systems(Update, merge_puddles);
        let left = ChemicalPuddle::from_solution(solution(&db, "water", 10), None);
        let right = ChemicalPuddle::from_solution(solution(&db, "sugar", 10), None);
        let distance = left.radius + right.radius - 0.02;
        assert!(
            distance > left.radius.max(right.radius) + MERGE_PADDING,
            "fixture must catch max-radius rather than sum-radius merging",
        );
        app.world_mut().spawn((left, Transform::default()));
        app.world_mut()
            .spawn((right, Transform::from_xyz(distance, 0.0, 0.0)));

        app.update();

        assert_eq!(
            app.world_mut()
                .query::<&ChemicalPuddle>()
                .iter(app.world())
                .count(),
            1,
        );
    }

    #[test]
    fn mixed_attribution_becomes_unknown_when_puddles_merge() {
        let db = chemistry();
        let mut app = App::new();
        app.add_systems(Update, merge_puddles);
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
        assert!(residue.remaining < PUDDLE_LIFETIME);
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
    fn thermite_marks_a_nearby_door_as_corroded() {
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
            .add_systems(Update, affect_world_with_new_puddles);

        app.update();

        assert!(app.world().get::<crate::door::Corroded>(door).is_some());
    }

    #[test]
    fn thermite_dissolves_the_designated_station_locker_prop() {
        let db = chemistry();
        let mut app = App::new();
        app.world_mut().spawn((
            ChemicalPuddle::from_solution(solution(&db, "thermite", 10), None),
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

        assert!(app.world().get::<crate::door::Corroded>(locker).is_some());
        assert!(app.world().get::<crate::lab::Solid>(locker).is_none());
        assert!(app
            .world()
            .get::<crate::interaction::Interactable>(locker)
            .is_none());
        assert_eq!(
            *app.world().get::<Visibility>(locker).unwrap(),
            Visibility::Hidden
        );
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
