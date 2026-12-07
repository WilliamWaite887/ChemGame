//! Authority-only stepping and newly produced material on existing puddles.
use super::*;
use std::collections::HashMap;

#[derive(Component)]
pub(super) struct PuddleActivation(pub Solution);

pub(super) fn finish_activations(
    mut commands: Commands,
    puddles: Query<Entity, With<PuddleActivation>>,
) {
    for entity in &puddles {
        commands.entity(entity).remove::<PuddleActivation>();
    }
}

pub(super) fn seat_puddles(
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut puddles: Query<(&mut Transform, &ChemicalPuddle), Added<ChemicalPuddle>>,
) {
    for (mut transform, puddle) in &mut puddles {
        if !puddle.on_floor() {
            continue;
        }
        let point = transform.translation;
        let floor = areas
            .as_ref()
            .and_then(|areas| {
                areas
                    .regions()
                    .iter()
                    .filter(|r| {
                        point.x >= r.bounds.min_x
                            && point.x <= r.bounds.max_x
                            && point.z >= r.bounds.min_z
                            && point.z <= r.bounds.max_z
                    })
                    .map(|r| r.floor_at(point))
                    .filter(|height| *height <= point.y + 0.05)
                    .max_by(f32::total_cmp)
            })
            .unwrap_or(0.0);
        transform.translation.y = floor + 0.018;
    }
}

pub(super) fn connected(
    a: Vec3,
    b: Vec3,
    solids: &Query<(Entity, &Transform, &crate::lab::Solid)>,
    left: Entity,
    right: Entity,
) -> bool {
    (a.y - b.y).abs() <= 0.15
        && unblocked(a + Vec3::Y * 0.05, b + Vec3::Y * 0.05, solids, left, right)
}

fn unblocked(
    a: Vec3,
    b: Vec3,
    solids: &Query<(Entity, &Transform, &crate::lab::Solid)>,
    left: Entity,
    right: Entity,
) -> bool {
    !solids.iter().any(|(entity, transform, solid)| {
        entity != left
            && entity != right
            && crate::interaction::authority_segment_blocked(
                a,
                b,
                transform.translation,
                solid.half_extents,
            )
    })
}

/// How far above a floor fire its flames lick a wall or ceiling.
const FLAME_HEIGHT: f32 = 1.2;

/// A spill for fire contact: entity, centre, radius, surface normal.
pub(super) type Spill = (Entity, Vec3, f32, Option<Vec3>);

/// Whether a fire reaches a spill. Flames rise: a floor fire climbs onto a
/// film whose lowest edge hangs within `FLAME_HEIGHT` above it, and a film
/// fire spreads across its own face. Fire only comes back down as a burning
/// drip.
pub(super) fn fire_reaches(
    (source, from, from_radius, from_normal): Spill,
    (target, to, to_radius, to_normal): Spill,
    solids: &Query<(Entity, &Transform, &crate::lab::Solid)>,
) -> bool {
    let reach = from_radius + to_radius + MERGE_PADDING;
    match (from_normal, to_normal) {
        (None, None) => {
            touching(from, from_radius, to, to_radius)
                && connected(from, to, solids, source, target)
        }
        (None, Some(normal)) => {
            // A disc's lowest point: a wall film hangs a radius below its
            // centre, a ceiling film not at all.
            let lowest = to.y - to_radius * (1.0 - normal.y * normal.y).max(0.0).sqrt();
            lowest >= from.y - 0.15
                && lowest - from.y <= FLAME_HEIGHT
                && horizontal_distance(from, to) <= reach
                && unblocked(
                    from + Vec3::Y * 0.05,
                    to + normal * 0.05,
                    solids,
                    source,
                    target,
                )
        }
        (Some(face), Some(normal)) => {
            face.dot(normal) > 0.9
                && from.distance(to) <= reach
                && unblocked(
                    from + face * 0.05,
                    to + normal * 0.05,
                    solids,
                    source,
                    target,
                )
        }
        (Some(_), None) => false,
    }
}

/// Kelvin per second a fire of intensity 1 pours into a spill it touches.
/// Thermite (750K) beside an ordinary fire takes about two seconds to catch,
/// which reads as a fuse rather than an instant flash.
const FIRE_HEATING: f32 = 220.0;
/// Fraction of the gap to room temperature a spill closes each second.
const SPILL_COOLING: f32 = 0.05;
const MAX_SPILL_TEMPERATURE: f32 = 2000.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn react_puddles(
    mut commands: Commands,
    db: Res<ChemDb>,
    time: Res<Time>,
    mut clocks: Local<HashMap<Entity, f32>>,
    mut puddles: Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    solids: Query<(Entity, &Transform, &crate::lab::Solid)>,
    mut reports: MessageWriter<crate::machines::ReactionsFired>,
) {
    clocks.retain(|entity, _| puddles.contains(*entity));
    // Heat is the one way spills light each other: a fire warms whatever it
    // touches, and each chemical's own fuel, detonation or recipe gate decides
    // what that warmth means.
    let fires: Vec<(Spill, f32)> = puddles
        .iter()
        .filter(|(_, _, puddle)| puddle.ignited)
        .map(|(entity, transform, puddle)| {
            (
                (entity, transform.translation, puddle.radius, puddle.normal),
                puddle.ignition_intensity.max(0.75),
            )
        })
        .collect();
    // Cold crosses the same boundary: a cryogenic spill draws the heat out of
    // whatever it touches, which is how a wet floor beside one turns to ice.
    let colds: Vec<(Entity, Vec3, f32, f32)> = puddles
        .iter()
        .filter(|(_, _, puddle)| puddle.chill_intensity > 0.0)
        .map(|(entity, transform, puddle)| {
            (
                entity,
                transform.translation,
                puddle.radius,
                puddle.solution.temperature.0,
            )
        })
        .collect();
    let elapsed = time.delta_secs();
    for (entity, transform, mut stored) in &mut puddles {
        let mut puddle = stored.clone();
        if !puddle.ignited {
            let this = (entity, transform.translation, puddle.radius, puddle.normal);
            let heating: f32 = fires
                .iter()
                .filter(|(fire, _)| fire_reaches(*fire, this, &solids))
                .map(|(_, intensity)| intensity * FIRE_HEATING)
                .sum();
            let coldest = colds
                .iter()
                .filter(|(source, position, radius, _)| {
                    *source != entity
                        && touching(*position, *radius, transform.translation, puddle.radius)
                        && connected(*position, transform.translation, &solids, *source, entity)
                })
                .map(|(.., kelvin)| *kelvin)
                .fold(f32::INFINITY, f32::min);
            let temperature = &mut puddle.solution.temperature;
            *temperature = if heating <= 0.0 && coldest < temperature.0 {
                chem_sim::thermal::approach(*temperature, chem_sim::Kelvin(coldest), 0.6, elapsed)
            } else if heating > 0.0 {
                chem_sim::Kelvin((temperature.0 + heating * elapsed).min(MAX_SPILL_TEMPERATURE))
            } else {
                chem_sim::thermal::approach(
                    *temperature,
                    chem_sim::Kelvin::AMBIENT,
                    SPILL_COOLING,
                    elapsed,
                )
            };
        }
        let dt = clocks.entry(entity).or_default();
        *dt = (*dt + time.delta_secs()).min(2.0);
        let before = puddle.solution.clone();
        let mut activation = Solution::unbounded();
        // Instant chemistry on merge, then the same 0.1s quantum as containers.
        let steps = (*dt / 0.1).floor() as usize;
        *dt -= steps as f32 * 0.1;
        for step in 0..=steps {
            let elapsed = if step == 0 { 0.0 } else { 0.1 };
            let mut environment = chem_sim::ReactionEnvironment::room(elapsed);
            environment.ignited = puddle.ignited;
            let report = chem_sim::resolve_in_environment(
                &mut puddle.solution,
                &db.reactions,
                elapsed,
                None,
                &mut environment,
            );
            let burn: f32 = report
                .effects
                .iter()
                .filter_map(|e| match e {
                    chem_sim::ReactionEffect::Burn(p) if *p > 0.0 => Some(*p),
                    _ => None,
                })
                .sum();
            if burn > 0.0 {
                // A fire is as fierce as the energy it is releasing.
                puddle.ignited = true;
                puddle.ignition_intensity = (burn * 4.0).clamp(0.75, 4.0);
            }
            if let Some(mut message) = crate::machines::ReactionsFired::from_report(entity, &report)
            {
                message.source = Some(crate::hazards::ReactionOrigin {
                    kind: crate::hazards::ReactionSource::Puddle,
                    position: transform.translation,
                    owner: puddle.owner,
                });
                reports.write(message);
            }
        }
        for (reagent, amount) in puddle.solution.iter() {
            let added = (amount - before.volume_of(reagent)).clamp_non_negative();
            if added.is_positive() && !db.reagents.get(reagent).world_effects.is_empty() {
                let _ = activation.add_profiled(
                    reagent,
                    added,
                    puddle.solution.purity_of(reagent),
                    puddle.solution.reagent_ph(reagent),
                );
            }
        }
        if !activation.is_empty() {
            commands.entity(entity).insert(PuddleActivation(activation));
        }
        let has = |test: fn(&WorldEffect) -> bool| {
            puddle
                .solution
                .iter()
                .any(|(id, _)| db.reagents.get(id).world_effects.iter().any(test))
        };
        let fuel = has(|e| matches!(e, WorldEffect::Flammable { .. }))
            || puddle
                .solution
                .iter()
                .any(|(id, _)| db.reagents.get(id).material.fuel.is_some());
        if !fuel {
            puddle.flammable_intensity = 0.0;
            puddle.flammable_remaining = 0.0;
            if !has(|e| matches!(e, WorldEffect::Ignite { .. })) {
                puddle.ignited = false;
                puddle.ignition_intensity = 0.0;
            }
        }
        if !has(|e| matches!(e, WorldEffect::Slippery { .. })) {
            puddle.slippery = 0.0;
            puddle.slip_strength = 0.0;
        }
        if !has(|e| matches!(e, WorldEffect::Chill { .. })) {
            puddle.chill_intensity = 0.0;
        }
        puddle.radius = radius_for(puddle.solution.total_volume()).max(puddle.foam_radius);
        if *stored != puddle {
            *stored = puddle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::ReactionsFired;
    fn app() -> App {
        let mut app = App::new();
        app.insert_resource(ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        ))
        .init_resource::<Time>()
        .add_message::<ReactionsFired>()
        .add_systems(Update, (merge_puddles, react_puddles).chain());
        app
    }
    fn puddle(app: &mut App, key: &str, amount: i32, position: Vec3) -> Entity {
        let db = app.world().resource::<ChemDb>();
        let id = db.reagent(key);
        let mut s = Solution::unbounded();
        let _ = s.add_profiled(id, Units::whole(amount), 1.0, db.reagents.get(id).ph);
        app.world_mut()
            .spawn((
                ChemicalPuddle::from_solution(s, None),
                Transform::from_translation(position),
            ))
            .id()
    }

    #[test]
    fn sb11_overlapping_pools_react_once_and_retain_ash() {
        let mut app = app();
        puddle(&mut app, "potassium", 5, Vec3::ZERO);
        puddle(&mut app, "water", 5, Vec3::new(0.3, 0.0, 0.0));
        app.update();
        let ash = app.world().resource::<ChemDb>().reagent("ash");
        let all: Vec<_> = app
            .world_mut()
            .query::<&ChemicalPuddle>()
            .iter(app.world())
            .collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].solution.volume_of(ash), Units::whole(10));
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ReactionsFired>>()
                .drain()
                .count(),
            1
        );
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ReactionsFired>>()
                .drain()
                .count(),
            0
        );
    }

    #[test]
    fn sb12_pools_cannot_merge_through_walls_or_between_levels() {
        for wall in [false, true] {
            let mut app = app();
            puddle(&mut app, "potassium", 5, Vec3::new(-0.2, 0.0, 0.0));
            puddle(
                &mut app,
                "water",
                5,
                Vec3::new(0.2, if wall { 0.0 } else { 2.0 }, 0.0),
            );
            if wall {
                app.world_mut().spawn((
                    Transform::from_xyz(0.0, 0.5, 0.0),
                    crate::lab::Solid {
                        half_extents: Vec3::new(0.05, 1.0, 2.0),
                    },
                ));
            }
            app.update();
            assert_eq!(
                app.world_mut()
                    .query::<&ChemicalPuddle>()
                    .iter(app.world())
                    .count(),
                2
            );
            assert_eq!(
                app.world_mut()
                    .resource_mut::<Messages<ReactionsFired>>()
                    .drain()
                    .count(),
                0
            );
        }
    }

    #[test]
    fn sb13_puddle_wire_roundtrip_preserves_composition_without_activation_replay() {
        let mut app = app();
        let id = puddle(&mut app, "water", 10, Vec3::ZERO);
        let original = app.world().get::<ChemicalPuddle>(id).unwrap();
        let bytes = postcard::to_allocvec(original).unwrap();
        let decoded: ChemicalPuddle = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(*original, decoded);
    }
}
