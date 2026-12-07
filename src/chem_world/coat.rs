//! What a spray or a splash leaves on somebody.
//!
//! Only part of what hits a person soaks in (`Route::absorbed`). The rest is
//! on their clothes: a coat that does what its chemistry does to whoever
//! wears it (an extinguisher or water puts them out, fuel waits for a spark,
//! lube costs them their footing) until it dries, burns or washes off. It
//! holds about a soaked shirt's worth; beyond that it runs to the floor.
use super::*;
use chem_sim::Runoff;

/// About a soaked shirt: one spray shot never runs off a person, a thrown
/// beaker does.
const COAT_HOLDS: Units = Units::whole(3);
/// How long ordinary wet clothes take to dry.
const COAT_SECONDS: f32 = 8.0;
/// Fuel, lube and glue hang on far longer.
const CLINGING_COAT_SECONDS: f32 = 30.0;
/// How much burning one unit of water on somebody puts out. First-pass.
const DOUSE_SECONDS_PER_UNIT: f32 = 2.0;
const DOUSE_INTENSITY_PER_UNIT: f32 = 0.5;

/// Chemistry on somebody's clothes. Replicated so every peer sees them drip.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChemicalCoat {
    pub solution: Solution,
    pub remaining: f32,
    /// Who put it there, when attributable.
    #[entities]
    pub owner: Option<Entity>,
}

/// Turns what did not soak in from every spray or splash on a body into a
/// coat, and lets it act on arrival.
#[allow(clippy::type_complexity)]
pub(super) fn coat_from_exposures(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut exposures: MessageReader<ChemicalExposure>,
    mut bodies: Query<(
        &Transform,
        &mut Body,
        &mut Bloodstream,
        Option<&mut ChemicalCoat>,
        Has<Chemist>,
    )>,
) {
    for exposure in exposures.read() {
        if exposure.source != ExposureSource::Direct
            || !matches!(exposure.route, Route::Sprayed | Route::Touched)
        {
            continue;
        }
        let Ok((at, mut body, mut blood, coat, chemist)) = bodies.get_mut(exposure.target) else {
            continue;
        };
        let offered = exposure.solution.total_volume().as_f64();
        let missed = 1.0 - exposure.route.absorbed().as_f64();
        let mut runoff = exposure
            .solution
            .clone()
            .split(Units::from_f64(offered * missed));
        if runoff.is_empty() {
            continue;
        }
        let mut held = coat
            .as_ref()
            .map_or_else(Solution::unbounded, |coat| coat.solution.clone());
        let vents = arrive(&runoff, &db, &mut body, &mut blood, &mut held);
        if let Some((radius, seconds)) = vents {
            // Smoke powder goes up as a cloud round them, not onto them.
            crate::hazards::spawn_smoke(
                &mut commands,
                crate::hazards::SmokeKind::Spill { seconds },
                radius,
                std::mem::replace(&mut runoff, Solution::unbounded()),
                exposure.actor,
                at.translation,
            );
        }
        let temperature = runoff.temperature;
        let _gone =
            runoff.split_where(|id| db.reagents.get(id).runoff(temperature) == Runoff::Evaporates);
        let incoming = runoff.total_volume();
        runoff.transfer_to(&mut held, incoming);
        let excess = held.total_volume() - COAT_HOLDS;
        if excess.is_positive() {
            let feet = if chemist {
                crate::player::EYE_HEIGHT
            } else {
                crate::crew::BODY_OFFSET
            };
            spawn_puddle(
                &mut commands,
                held.split(excess),
                at.translation - Vec3::Y * feet,
                exposure.actor,
            );
        }
        if held.is_empty() {
            commands.entity(exposure.target).remove::<ChemicalCoat>();
            continue;
        }
        let lasts = if held
            .iter()
            .any(|(id, _)| db.reagents.get(id).runoff(held.temperature) == Runoff::Clings)
        {
            CLINGING_COAT_SECONDS
        } else {
            COAT_SECONDS
        };
        match coat {
            Some(mut coat) => {
                coat.solution = held;
                coat.remaining = coat.remaining.max(lasts);
                coat.owner = coat.owner.filter(|owner| Some(*owner) == exposure.actor);
            }
            None => {
                commands.entity(exposure.target).insert(ChemicalCoat {
                    solution: held,
                    remaining: lasts,
                    owner: exposure.actor,
                });
            }
        }
    }
}

/// What newly landed chemistry does to its wearer the moment it lands, the
/// way a fresh spill acts on whoever is standing in it. Returns the smoke a
/// smoke-releasing coat goes up as, if it does.
fn arrive(
    runoff: &Solution,
    db: &ChemDb,
    body: &mut Body,
    blood: &mut Bloodstream,
    held: &mut Solution,
) -> Option<(f32, f32)> {
    let mut smoke = None::<(f32, f32)>;
    for (id, amount) in runoff.iter() {
        let purity = runoff.purity_of(id).clamp(0.0, 1.0);
        let reagent = db.reagents.get(id);
        if reagent.material.water {
            let units = amount.as_f32() * purity;
            blood.0.counter_status(
                StatusKind::Burning,
                units * DOUSE_SECONDS_PER_UNIT,
                units * DOUSE_INTENSITY_PER_UNIT,
            );
        }
        for effect in &reagent.world_effects {
            match *effect {
                WorldEffect::Clean { strength } if strength * purity > 0.0 => held.clear(),
                WorldEffect::Extinguish { seconds, .. } => {
                    let seconds = seconds * purity;
                    blood
                        .0
                        .counter_status(StatusKind::Burning, seconds, seconds);
                }
                WorldEffect::Ignite { intensity, seconds } => {
                    blood
                        .0
                        .add_status(StatusKind::Burning, seconds * purity, intensity * purity);
                }
                WorldEffect::Chill { kelvin_per_unit } => {
                    let intensity = (kelvin_per_unit * purity / 2.0).clamp(0.0, 2.5);
                    blood.0.add_status(StatusKind::Chilled, 4.0, intensity);
                }
                WorldEffect::Flash { seconds, .. } => {
                    blood
                        .0
                        .add_status(StatusKind::Blurred, seconds * purity, 2.0);
                }
                // The same shock a live spill gives whoever stands in it.
                WorldEffect::Electrify { intensity } => {
                    let charge = intensity * purity;
                    let previous = body.0.collapsed;
                    body.0.apply(chem_sim::Damage::of(
                        chem_sim::DamageKind::Burn,
                        Units::from_f64((charge * 2.0) as f64),
                    ));
                    blood.0.reconcile_collapse(&mut body.0, previous);
                    if charge >= 1.5 {
                        blood.0.add_status(StatusKind::KnockedDown, 1.5, 1.0);
                    } else {
                        blood.0.add_status(
                            StatusKind::Unsteady,
                            chem_sim::body::TICK_SECONDS,
                            charge,
                        );
                    }
                }
                WorldEffect::ReleaseSmoke { radius, seconds } => {
                    let (r, s) = smoke.unwrap_or_default();
                    smoke = Some((r.max(radius * purity.sqrt()), s.max(seconds * purity)));
                }
                _ => {}
            }
        }
    }
    smoke
}

/// A coat keeps acting while it is worn: glue drags, lube unsteadies, an
/// aura carries. Fuel on somebody who catches fire from anything flares to
/// the fuel's own heat and burns off. Then it dries.
pub(super) fn wear_coats(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    clock: Res<MetabolismClock>,
    mut coats: Query<(Entity, &mut ChemicalCoat, &mut Bloodstream)>,
) {
    let beat = chem_sim::body::TICK_SECONDS;
    for (entity, mut coat, mut blood) in &mut coats {
        coat.remaining -= time.delta_secs();
        let fuel = strongest(&coat.solution, &db, |effect| match effect {
            WorldEffect::Flammable { intensity, .. } => Some(intensity),
            _ => None,
        });
        if fuel > 0.0 && blood.0.status(StatusKind::Burning).intensity > 0.0 {
            let seconds = strongest(&coat.solution, &db, |effect| match effect {
                WorldEffect::Flammable { seconds, .. } => Some(seconds),
                _ => None,
            });
            blood.0.add_status(StatusKind::Burning, seconds, fuel);
            let _burnt = coat.solution.split_where(|id| {
                db.reagents
                    .get(id)
                    .world_effects
                    .iter()
                    .any(|effect| matches!(effect, WorldEffect::Flammable { .. }))
            });
        }
        if clock.0.just_finished() {
            let drag = strongest(&coat.solution, &db, |effect| match effect {
                WorldEffect::Sticky { strength } => Some(strength),
                _ => None,
            });
            if drag > 0.0 {
                blood.0.add_status(StatusKind::Sluggish, beat, drag);
            }
            let slick = strongest(&coat.solution, &db, |effect| match effect {
                WorldEffect::Slippery { strength, .. } => Some(strength),
                _ => None,
            });
            if slick > 0.0 {
                blood.0.add_status(StatusKind::Unsteady, beat, slick);
            }
            for (id, _) in coat.solution.iter() {
                let purity = coat.solution.purity_of(id).clamp(0.0, 1.0);
                for effect in &db.reagents.get(id).world_effects {
                    if let WorldEffect::Aura {
                        status, intensity, ..
                    } = *effect
                    {
                        blood.0.add_status(status, beat, intensity * purity);
                    }
                }
            }
        }
        if coat.remaining <= 0.0 || coat.solution.is_empty() {
            commands.entity(entity).remove::<ChemicalCoat>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coat_app() -> App {
        let mut app = App::new();
        app.insert_resource(ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        ))
        .init_resource::<Time>()
        .init_resource::<MetabolismClock>()
        .add_message::<ChemicalExposure>()
        .add_systems(Update, (coat_from_exposures, wear_coats).chain());
        app
    }

    fn crew(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                Transform::from_xyz(0.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
            ))
            .id()
    }

    /// What `body::handle_apply_held` records when a spray or splash lands.
    fn hit(app: &mut App, target: Entity, key: &str, units: i32, route: Route) {
        let db = app.world().resource::<ChemDb>();
        let id = db.reagent(key);
        let mut solution = Solution::unbounded();
        let _ = solution.add_profiled(id, Units::whole(units), 1.0, db.reagents.get(id).ph);
        app.world_mut().write_message(ChemicalExposure {
            actor: None,
            target,
            route,
            source: ExposureSource::Direct,
            solution,
            authorized: false,
            helpful: false,
            harmful: false,
            illicit: false,
            overdose: false,
        });
        app.update();
    }

    fn burning(app: &App, body: Entity) -> f32 {
        app.world()
            .get::<Bloodstream>(body)
            .unwrap()
            .0
            .status(StatusKind::Burning)
            .intensity
    }

    fn set_alight(app: &mut App, body: Entity, intensity: f32) {
        app.world_mut()
            .get_mut::<Bloodstream>(body)
            .unwrap()
            .0
            .add_status(StatusKind::Burning, 5.0, intensity);
    }

    fn pooled(app: &mut App) -> Units {
        app.world_mut()
            .query::<&ChemicalPuddle>()
            .iter(app.world())
            .map(|spill| spill.solution.total_volume())
            .sum()
    }

    #[test]
    fn water_or_an_extinguisher_sprayed_on_a_burning_person_puts_them_out() {
        for key in ["water", "carbon_dioxide"] {
            let mut app = coat_app();
            let body = crew(&mut app);
            set_alight(&mut app, body, 0.75);
            hit(&mut app, body, key, 3, Route::Sprayed);
            assert_eq!(burning(&app, body), 0.0, "{key}");
        }
    }

    #[test]
    fn fuel_on_somebody_waits_for_a_spark_then_flares_and_burns_off() {
        let mut app = coat_app();
        let body = crew(&mut app);
        hit(&mut app, body, "welding_fuel", 3, Route::Sprayed);
        assert_eq!(burning(&app, body), 0.0, "fuel alone does not burn");
        assert!(app.world().get::<ChemicalCoat>(body).is_some());
        set_alight(&mut app, body, 0.3);
        app.update();
        assert!(burning(&app, body) > 1.0, "the soaked fuel flares");
        assert!(
            app.world().get::<ChemicalCoat>(body).is_none(),
            "and is gone"
        );
    }

    #[test]
    fn one_spray_shot_soaks_in_but_a_thrown_beaker_runs_to_the_floor() {
        let mut app = coat_app();
        let body = crew(&mut app);
        hit(&mut app, body, "water", 3, Route::Sprayed);
        assert_eq!(pooled(&mut app), Units::ZERO);
        let held = app
            .world()
            .get::<ChemicalCoat>(body)
            .unwrap()
            .solution
            .total_volume();
        assert!(held.is_positive() && held < Units::whole(3));

        let mut splashed = coat_app();
        let body = crew(&mut splashed);
        hit(&mut splashed, body, "water", 10, Route::Touched);
        // 85% of ten misses the skin; a soaked shirt keeps three of it.
        assert_eq!(pooled(&mut splashed), Units::from_f64(8.5) - COAT_HOLDS);
    }

    #[test]
    fn a_cleaner_washes_a_coat_off_and_then_dries_itself() {
        let mut app = coat_app();
        let body = crew(&mut app);
        hit(&mut app, body, "space_lube", 3, Route::Sprayed);
        assert!(app.world().get::<ChemicalCoat>(body).is_some());
        hit(&mut app, body, "space_cleaner", 3, Route::Sprayed);
        assert!(app.world().get::<ChemicalCoat>(body).is_none());
    }

    #[test]
    fn a_coat_comes_only_from_a_direct_spray_or_splash() {
        let mut app = coat_app();
        let body = crew(&mut app);
        hit(&mut app, body, "water", 10, Route::Ingested);
        hit(&mut app, body, "water", 10, Route::Injected);
        app.world_mut().write_message(ChemicalExposure {
            actor: None,
            target: body,
            route: Route::Touched,
            source: ExposureSource::Puddle,
            solution: Solution::unbounded(),
            authorized: false,
            helpful: false,
            harmful: false,
            illicit: false,
            overdose: false,
        });
        app.update();
        assert!(app.world().get::<ChemicalCoat>(body).is_none());
    }
}
