//! Hostile NPCs walking at the chemist and hitting them.
//!
//! Moved out of `showdown` so every hostile thread shares one implementation:
//! the showdown's own `Assailant`, the Cult's guards and finale muscle, and
//! Bound converts. Only what inserts [`Pursuit`] differs per caller.
//!
//! A pursuit is escapable by design. A hunter that cannot route to its target
//! within the leash for long enough gives up and goes back to what it was
//! doing — so corners, distance and concealment drugs are real tactics — unless
//! it was made [`Pursuit::relentless`], as a showdown's finale fighters are.
//!
//! The chemist's own blows live in [`melee`]; Security's answer to them in
//! [`security`].

mod intervention;
mod melee;
pub(crate) mod security;
pub(crate) mod strike;

pub use intervention::{force_permitted, InterventionGrounds};
pub use melee::{spawn_melee_weapon, Assaulted, MeleeKind, MeleeWeapon};
pub use strike::CommittedStrike;

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, DamageKind, Units};

use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::crew::BODY_OFFSET;
use crate::hazards::{HazardFelt, HazardKind};
use crate::lab::WalkableAreas;
use crate::nav::{NavGraph, Trail};
use crate::player::Chemist;

/// How close a pursuer has to be to land a hit.
const REACH: f32 = 1.2;
const REPATH_SECONDS: f32 = 0.25;
/// How long a hunter that gave up ignores whoever it just lost. Without it,
/// proximity aggro re-notices the same chemist on the very next tick.
pub(crate) const AGGRO_COOLDOWN_SECONDS: f32 = 4.0;

/// How fast chemistry lets a body fight: the same multiplier that sets its
/// walking pace (`chem_sim::Bloodstream::movement_multiplier`), so a
/// stimulant that speeds your stride speeds your swing, and a sedative slows
/// both — for a chemist and for whoever is fighting them alike. Heavy
/// sedation stops a fight outright elsewhere (`incapacitated`); this is the
/// range short of that. The floor keeps a cooldown finite.
pub(crate) fn combat_tempo(blood: Option<&Bloodstream>) -> f32 {
    blood.map_or(1.0, |blood| blood.0.movement_multiplier().clamp(0.25, 1.8))
}

/// A staff impact interrupts attacks without adding a chemical status or injury.
#[derive(Component)]
pub(crate) struct ImpactRecovery {
    pub remaining: f32,
}

fn tick_impact_recovery(
    mut commands: Commands,
    time: Res<Time>,
    mut impacts: Query<(Entity, &mut ImpactRecovery)>,
) {
    for (entity, mut impact) in &mut impacts {
        impact.remaining -= time.delta_secs();
        if impact.remaining <= 0.0 {
            commands.entity(entity).remove::<ImpactRecovery>();
        }
    }
}

pub struct CombatPlugin;

impl Plugin for CombatPlugin {
    fn build(&self, app: &mut App) {
        // `run_pursuers` itself stays in `showdown`'s chain, which orders it
        // after arrivals turn hostile and before the showdown resolves.
        app.add_message::<Assaulted>().add_systems(
            Update,
            (
                (
                    tick_aggro_cooldowns,
                    tick_impact_recovery
                        .before(melee::handle_melee)
                        .before(strike::run_committed_strikes),
                    (melee::handle_melee, security::security_responds).chain(),
                    strike::run_committed_strikes.run_if(resource_exists::<crate::lab::MapReady>),
                )
                    .run_if(crate::net::is_authority),
                // Spawn on the authority, dress everywhere.
                melee::dress_melee_weapons,
            )
                .run_if(in_state(crate::AppState::Playing)),
        );
    }
}

/// Where a hunter goes back to when it stops hunting. Authority-only.
///
/// A utility agent does not need one — its own utility work walks it
/// somewhere sensible — but a stationed body with no route of its own (a
/// Cult guard) otherwise stands wherever it gave up: in the chemist's lab,
/// waiting for them to get back up.
#[derive(Component, Clone, Copy, Debug)]
pub struct Home(pub Vec3);

/// A hunter that recently gave up. Proximity aggro skips anything carrying
/// this until it runs out.
#[derive(Component, Debug)]
pub struct AggroCooldown(pub f32);

fn tick_aggro_cooldowns(
    mut commands: Commands,
    time: Res<Time>,
    mut cooling: Query<(Entity, &mut AggroCooldown)>,
) {
    for (entity, mut cooldown) in &mut cooling {
        cooldown.0 -= time.delta_secs();
        if cooldown.0 <= 0.0 {
            commands.entity(entity).remove::<AggroCooldown>();
        }
    }
}

/// Walks toward the nearest chemist. Replaces [`CrewRoute`] rather than
/// coexisting with it — two systems writing one `Transform` would fight, and
/// the waypoint route has nothing useful to say about a moving target.
///
/// Shared by every hostile-NPC thread in the game, not just the showdown's
/// own [`Assailant`] — [`crate::cult::Cultist`] rides this exact component
/// too. Nothing about walking toward the nearest chemist and hitting them is
/// antagonist-specific; only what inserts `Pursuit` differs per caller.
#[derive(Component)]
pub struct Pursuit {
    notice_remaining: f32,
    telegraph_attacks: bool,
    attack_announced: bool,
    speed: f32,
    /// Seconds until this one can land another hit.
    cooldown: f32,
    /// Seconds between hits once in reach — also what `cooldown` resets to.
    hit_every: f32,
    /// Brute damage dealt per hit.
    hit_brute: i32,
    /// The route to the target's last sampled position, and the walking of it.
    /// Shared with `crate::crew::Errand`, which wants exactly this and none of
    /// the hitting — see [`Trail`].
    trail: Trail,
    /// Whether the last tick actually closed any distance. See
    /// [`Pursuit::is_moving`].
    moving: bool,
    /// Whether losing the target makes this one give up. See
    /// [`Pursuit::relentless`].
    leashed: bool,
    /// Seconds this one has been unable to sense its target. Cleared every
    /// tick it has a short enough route; past `give_up_seconds` it gives up.
    lost_seconds: f32,
    /// The one chemist this hunt is about, when it is about someone. See
    /// [`Pursuit::at`].
    target: Option<Entity>,
}

impl Pursuit {
    /// `cooldown` starts equal to `hit_every` — the "off cooldown the moment
    /// it arrives" behaviour `turn_hostile_on_arrival` always had.
    pub(crate) fn new(speed: f32, hit_every: f32, hit_brute: i32) -> Self {
        Self {
            notice_remaining: 0.0,
            telegraph_attacks: false,
            attack_announced: false,
            speed,
            cooldown: hit_every,
            hit_every,
            hit_brute,
            // A default `Trail` is due for its first replan immediately, which
            // is the "no route until the first tick" state this used to spell
            // out with an explicit `repath_in: 0.0`.
            trail: Trail::default(),
            moving: false,
            leashed: true,
            lost_seconds: 0.0,
            target: None,
        }
    }

    /// Hunts this chemist and nobody else: Security goes after whoever threw
    /// the punch, not whichever player happens to be standing closer.
    pub(crate) fn at(mut self, chemist: Entity) -> Self {
        self.target = Some(chemist);
        self
    }

    /// Never gives up. For a showdown's finale fighters: the confrontation
    /// the whole save built toward cannot be walked away from.
    pub(crate) fn relentless(mut self) -> Self {
        self.leashed = false;
        self
    }

    /// Enables windups without restarting a chase or its attack cooldown.
    pub(crate) fn with_attack_telegraphs(mut self) -> Self {
        self.telegraph_attacks = true;
        self
    }

    pub(crate) fn promote_cult_finale(&mut self) {
        self.leashed = false;
        self.telegraph_attacks = true;
    }

    /// Cult guards first acknowledge the player, then telegraph each strike.
    pub(crate) fn with_notice(mut self) -> Self {
        self.notice_remaining = 1.0;
        self.with_attack_telegraphs()
    }

    /// Whether they are actually closing on someone right now.
    ///
    /// `crew::drive_crew_animation` needs this because a `Pursuit` *replaces*
    /// `CrewRoute`, and the walk cycle used to be chosen from `CrewRoute`
    /// alone — so every assailant and every cultist has been sliding across
    /// the floor in a standing pose. Nothing else about pursuit changed here;
    /// it simply now says out loud what it was already doing.
    pub fn is_moving(&self) -> bool {
        self.moving
    }
}

/// Walks every pursuer at whoever is nearest and hits them when it gets
/// there. Shared by both [`Assailant`] and [`crate::cult::Cultist`] — nothing
/// here is antagonist-specific; only what inserted the [`Pursuit`] differs.
///
/// The damage call is the second site of the pattern
/// `rogue_security::expire_rogue_encounters` established — through the
/// replicated [`Body`], with a `HazardFelt` alongside so `fx` kicks the
/// victim's camera. Nothing about how a chemist takes damage is new here.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn run_pursuers(
    mut commands: Commands,
    time: Res<Time>,
    nav: Option<Res<NavGraph>>,
    areas: Option<Res<WalkableAreas>>,
    mut pursuers: Query<(
        Entity,
        &mut Transform,
        &mut Pursuit,
        Option<&Body>,
        Option<&Bloodstream>,
        Has<crate::utility_ai::UtilityAgent>,
        Option<&mut crate::utility_ai::ControlOwner>,
        Option<&mut crate::utility_ai::LocomotionOwner>,
        Option<&Home>,
        Has<crate::cult::Cultist>,
        Option<&crate::allegiance::Vested>,
        Has<ImpactRecovery>,
    )>,
    mut chemists: Query<
        (
            Entity,
            &Transform,
            &mut Body,
            Option<&Chemist>,
            Option<&Bloodstream>,
        ),
        Without<Pursuit>,
    >,
    script: Option<Res<crate::arc::Script>>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    mut motion: Option<ResMut<crate::npc_motion::NpcMotion>>,
) {
    let dt = time.delta_secs();

    let leash = script.as_ref().map(|script| {
        (
            script.showdown.leash_metres,
            script.showdown.give_up_seconds,
        )
    });

    for (
        entity,
        mut transform,
        mut pursuit,
        body,
        blood,
        utility_agent,
        mut owner,
        mut locomotion,
        home,
        cultist,
        vested,
        recovering,
    ) in &mut pursuers
    {
        if recovering
            || body.is_some_and(|body| body.0.collapsed)
            || blood.is_some_and(|blood| {
                blood.0.incapacitated()
                    || blood.0.status(chem_sim::StatusKind::Pacified).intensity > 0.0
            })
            || (utility_agent
                && (owner.as_deref() != Some(&crate::utility_ai::ControlOwner::Pursuit)
                    || locomotion.as_deref() != Some(&crate::utility_ai::LocomotionOwner::Pursuit)))
        {
            pursuit.moving = false;
            continue;
        }
        // A stimulated hunter closes and strikes faster; a sedated one drags.
        let tempo = combat_tempo(blood);
        pursuit.cooldown -= dt * tempo;
        if pursuit.notice_remaining > 0.0 {
            pursuit.notice_remaining = (pursuit.notice_remaining - dt).max(0.0);
            pursuit.moving = false;
            continue;
        }
        // Cleared up front, so nobody to chase, no route, or standing in reach
        // hitting all leave them still rather than holding last tick's stride.
        pursuit.moving = false;

        // Nearest by squared distance — the square root would only be needed
        // to compare against `REACH`, which is cheaper to square.
        let mut nearest: Option<(f32, Entity, Vec3, f32)> = None;
        for (entity, chemist_transform, chemist_body, chemist, chemist_blood) in &chemists {
            // A named target can be anyone with a body (Security after the
            // Spy's operative); otherwise only chemists are hunted.
            match pursuit.target {
                Some(target) if target != entity => continue,
                None if chemist.is_none() => continue,
                _ => {}
            }
            // Someone on the floor is not a target. A hunter that kept
            // standing over them would still be there, swinging, the moment
            // Medical got them back on their feet.
            if chemist_body.0.collapsed {
                continue;
            }
            let offset = chemist_transform.translation - transform.translation;
            let distance = offset.length_squared();
            if nearest.is_none_or(|(best, _, _, _)| distance < best) {
                let hidden = chemist_blood.map_or(0.0, |blood| blood.0.concealment());
                nearest = Some((distance, entity, chemist_transform.translation, hidden));
            }
        }
        let Some((distance, target_entity, target, hidden)) = nearest else {
            // Nobody left standing: the hunt is over, and they walk away. A
            // relentless finale fighter stays — the showdown resolves on its
            // own when every chemist is down.
            if pursuit.leashed {
                stand_down(
                    &mut commands,
                    entity,
                    owner.as_deref_mut(),
                    locomotion.as_deref_mut(),
                    home.copied(),
                );
            }
            continue;
        };

        if pursuit.trail.due_for_replan(dt, REPATH_SECONDS) {
            pursuit
                .trail
                .plan(nav.as_deref(), transform.translation, target);
        }

        // Can it still sense them? The walk *through the nav graph* is the
        // measure, not a straight line: someone just behind a wall is far by
        // this count. Concealment shrinks it, so a drug that hides you keeps
        // working after you have been seen.
        if let Some((leash_metres, give_up_seconds)) = leash {
            let reach = leash_metres * (1.0 - hidden);
            let sensed = pursuit.trail.ends_at(target)
                && pursuit
                    .trail
                    .remaining(transform.translation)
                    .is_some_and(|walk| walk <= reach);
            if sensed {
                pursuit.lost_seconds = 0.0;
            } else {
                pursuit.lost_seconds += dt;
                if pursuit.leashed && pursuit.lost_seconds >= give_up_seconds {
                    stand_down(
                        &mut commands,
                        entity,
                        owner.as_deref_mut(),
                        locomotion.as_deref_mut(),
                        home.copied(),
                    );
                    continue;
                }
            }
        }

        // Euclidean proximity alone is not enough: two people can be less
        // than arm's reach apart on opposite sides of a wall. The cached route
        // must both end at this sampled target and be short enough to hit.
        let route_targets_chemist = pursuit.trail.ends_at(target);
        let route_in_reach = pursuit
            .trail
            .remaining(transform.translation)
            .is_some_and(|walk| walk <= REACH);
        if distance > REACH * REACH || !route_targets_chemist || !route_in_reach {
            // Follow portal waypoints rather than walking straight through
            // department walls. No route deliberately means no motion: a
            // disconnected graph must not revive the old wall-phasing path.
            let step = pursuit.speed * tempo * dt;
            let heading = pursuit.trail.walk_avoiding(
                &mut transform,
                areas.as_deref(),
                step,
                BODY_OFFSET,
                motion.as_deref_mut().map(|m| (entity, m)),
            );
            // Face the way they are going, the same as `crew::walk_route` and
            // errands. Without this a hunter slid toward you back-first.
            if let Some(heading) = heading {
                face(&mut transform, heading);
            }
            pursuit.moving = heading.is_some();
            continue;
        }
        // In reach: square up to whoever is about to be hit.
        let toward = target - transform.translation;
        face(&mut transform, toward);
        if pursuit.telegraph_attacks && !pursuit.attack_announced && pursuit.cooldown <= 0.4 {
            pursuit.attack_announced = true;
            pursuit.cooldown = 0.4;
            if cultist || vested.is_some_and(|vested| vested.faction == crate::arc::AntagId::Cult) {
                crate::cult::emit_sound(&mut sounds, Sfx::CultAttackWindup, transform.translation);
            }
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: entity,
                    item: None,
                    kind: crate::stagecraft::ActionKind::CultAttack,
                    target,
                },
            );
        }
        if pursuit.cooldown > 0.0 {
            continue;
        }
        pursuit.attack_announced = false;
        pursuit.cooldown = pursuit.hit_every;

        // In reach and off cooldown: hit whoever is in reach, once.
        for (entity, chemist_transform, mut body, chemist, _) in &mut chemists {
            if entity != target_entity {
                continue;
            }
            let offset = chemist_transform.translation - transform.translation;
            if offset.length_squared() > REACH * REACH {
                continue;
            }
            body.0.apply(Damage::of(
                DamageKind::Brute,
                Units::whole(pursuit.hit_brute),
            ));
            if let Some(chemist) = chemist {
                felt.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: HazardFelt {
                        kind: HazardKind::Assault,
                        strength: 0.9,
                        from: Some(transform.translation),
                    },
                });
            }
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::AssaultImpact, transform.translation));
            }
            break;
        }
    }
}

/// Turns a body to look along `direction` on the floor plane, with the same
/// convention `crew::walk_route` uses. A zero direction leaves it alone.
fn face(transform: &mut Transform, direction: Vec3) {
    let flat = Vec3::new(direction.x, 0.0, direction.z);
    if flat.length_squared() > 1e-6 {
        transform.rotation = Quat::from_rotation_y(flat.x.atan2(flat.z));
    }
}

/// Stops hunting and goes back to whatever it was doing. A utility agent is
/// handed back through the same compare-and-swap every other controller
/// uses — `utility_ai::invariants` panics on a `Pursuit` owner with no
/// `Pursuit` component, so the two must change in the same frame.
pub(crate) fn stand_down(
    commands: &mut Commands,
    entity: Entity,
    owner: Option<&mut crate::utility_ai::ControlOwner>,
    locomotion: Option<&mut crate::utility_ai::LocomotionOwner>,
    home: Option<Home>,
) {
    commands
        .entity(entity)
        .remove::<Pursuit>()
        .insert(AggroCooldown(AGGRO_COOLDOWN_SECONDS));
    if owner.is_none() {
        if let Some(Home(at)) = home {
            crate::crew::send_on_errand(commands, entity, crate::crew::ErrandGoal::Point(at));
        }
    }
    if let (Some(owner), Some(locomotion)) = (owner, locomotion) {
        if crate::utility_ai::try_handoff(
            owner,
            crate::utility_ai::ControlOwner::Pursuit,
            crate::utility_ai::ControlOwner::UtilityAction,
        )
        .is_ok()
        {
            *locomotion = crate::utility_ai::LocomotionOwner::None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::ArcScript;
    use crate::lab::Bounds;
    use crate::showdown::Assailant;
    use crate::threat;
    use std::time::Duration;

    fn script() -> ArcScript {
        ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap()
    }

    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    fn pursuit_app(areas: WalkableAreas) -> App {
        let graph = NavGraph::build(&areas, 0.0);
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .insert_resource(graph)
            .insert_resource(areas)
            .init_resource::<Time>()
            .add_message::<ToClients<HazardFelt>>()
            .add_systems(Update, run_pursuers);
        app
    }

    fn spawn_pursuit_pair(app: &mut App, hunter: Vec3, target: Vec3) -> (Entity, Entity) {
        let assailant = app
            .world_mut()
            .spawn((
                Assailant,
                Transform::from_translation(hunter),
                Pursuit::new(3.0, 10.0, 8),
            ))
            .id();
        let chemist = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Transform::from_translation(target),
            ))
            .id();
        (assailant, chemist)
    }

    #[test]
    fn cult_notice_and_strike_cue_precede_real_damage() {
        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -4.0,
                max_x: 4.0,
                min_z: -2.0,
                max_z: 2.0,
            },
            None,
        );
        let mut app = pursuit_app(areas);
        app.add_message::<crate::stagecraft::ActionCue>()
            .add_message::<EmitWorldSfx>();
        let (hunter, target) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::X * 0.5);
        app.world_mut().entity_mut(hunter).insert((
            Pursuit::new(1.6, 1.5, 5).with_notice(),
            crate::cult::Cultist {
                wards_incident: None,
                tier: crate::cult::CultistTier::Blooded,
            },
        ));
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(
            app.world().get::<Body>(target).unwrap().0.total(),
            Units::ZERO
        );
        for _ in 0..2 {
            app.update();
        }
        let cues: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<crate::stagecraft::ActionCue>>()
            .drain()
            .collect();
        let sounds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .map(|cue| cue.sound)
            .collect();
        assert_eq!(sounds, vec![Sfx::CultAttackWindup]);
        assert!(cues.iter().any(
            |cue| cue.actor == hunter && cue.kind == crate::stagecraft::ActionKind::CultAttack
        ));
        assert_eq!(
            app.world().get::<Body>(target).unwrap().0.total(),
            Units::ZERO
        );
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            app.world().get::<Body>(target).unwrap().0.total(),
            Units::whole(5)
        );
    }

    #[test]
    fn pax_stops_hostile_pursuit_without_sedating_the_subject() {
        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -4.0,
                max_x: 4.0,
                min_z: -2.0,
                max_z: 2.0,
            },
            None,
        );
        let mut app = pursuit_app(areas);
        let (assailant, chemist) =
            spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(3.0, 0.0, 0.0));
        let mut blood = Bloodstream::default();
        blood.0.add_status(chem_sim::StatusKind::Pacified, 8.0, 1.0);
        app.world_mut().entity_mut(assailant).insert(blood);
        let before = app.world().get::<Transform>(assailant).unwrap().translation;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(2.0));

        app.update();

        assert_eq!(
            app.world().get::<Transform>(assailant).unwrap().translation,
            before,
            "pacification should halt pursuit"
        );
        assert_eq!(
            app.world().get::<Body>(chemist).unwrap().0.total(),
            Units::ZERO,
            "pacification prevents attacks without requiring sedation"
        );
        assert_eq!(
            app.world()
                .get::<Bloodstream>(assailant)
                .unwrap()
                .0
                .status(chem_sim::StatusKind::Sedated)
                .intensity,
            0.0
        );
    }

    #[test]
    fn a_utility_pursuer_moves_only_with_exact_pursuit_ownership_and_while_conscious() {
        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -4.0,
                max_x: 8.0,
                min_z: -2.0,
                max_z: 2.0,
            },
            None,
        );
        let mut app = pursuit_app(areas);
        let (assailant, chemist) =
            spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(6.0, 0.0, 0.0));
        app.world_mut().entity_mut(assailant).insert((
            Body::default(),
            Bloodstream::default(),
            crate::utility_ai::UtilityControlBundle::new(crate::utility_ai::UtilityAgent::new(
                55, 0,
            )),
        ));
        let start = app.world().get::<Transform>(assailant).unwrap().translation;

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.5));
        app.update();
        assert_eq!(
            app.world().get::<Transform>(assailant).unwrap().translation,
            start,
            "a Pursuit component cannot bypass the utility locomotion owner",
        );

        *app.world_mut()
            .get_mut::<crate::utility_ai::ControlOwner>(assailant)
            .unwrap() = crate::utility_ai::ControlOwner::Pursuit;
        *app.world_mut()
            .get_mut::<crate::utility_ai::LocomotionOwner>(assailant)
            .unwrap() = crate::utility_ai::LocomotionOwner::Pursuit;
        app.world_mut()
            .get_mut::<Body>(assailant)
            .unwrap()
            .0
            .collapsed = true;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.5));
        app.update();
        assert_eq!(
            app.world().get::<Transform>(assailant).unwrap().translation,
            start,
            "collapse overrides a valid pursuit lease",
        );
        assert_eq!(
            app.world().get::<Body>(chemist).unwrap().0.total(),
            Units::ZERO,
        );
    }

    #[test]
    fn an_assailant_follows_portals_and_repaths_to_a_moving_chemist() {
        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -1.0,
                max_x: 2.0,
                min_z: -1.0,
                max_z: 1.0,
            },
            None,
        );
        areas.push(
            Bounds {
                min_x: 1.0,
                max_x: 3.0,
                min_z: -1.0,
                max_z: 5.0,
            },
            None,
        );
        areas.push(
            Bounds {
                min_x: 1.0,
                max_x: 7.0,
                min_z: 4.0,
                max_z: 6.0,
            },
            None,
        );
        let mut app = pursuit_app(areas);
        let original_target = Vec3::new(6.0, 0.0, 5.0);
        let moved_target = Vec3::new(5.0, 0.0, 5.0);
        let (assailant, chemist) = spawn_pursuit_pair(&mut app, Vec3::ZERO, original_target);

        advance(&mut app, 0.1);
        let transform = app.world().get::<Transform>(assailant).unwrap();
        assert!(transform.translation.x > 0.0);
        assert_eq!(
            transform.translation.z, 0.0,
            "the first leg should aim for the corridor portal, not cut diagonally through the wall"
        );
        assert_eq!(
            app.world().get::<Pursuit>(assailant).unwrap().trail.end(),
            Some(original_target)
        );

        app.world_mut()
            .get_mut::<Transform>(chemist)
            .unwrap()
            .translation = moved_target;
        advance(&mut app, 0.1);
        assert_eq!(
            app.world().get::<Pursuit>(assailant).unwrap().trail.end(),
            Some(original_target),
            "the route should be cached between quarter-second samples"
        );
        advance(&mut app, 0.16);
        assert_eq!(
            app.world().get::<Pursuit>(assailant).unwrap().trail.end(),
            Some(moved_target.with_y(0.93))
        );
    }

    #[test]
    fn an_assailant_stops_when_the_nav_graph_has_no_route() {
        let mut areas = WalkableAreas::default();
        for x in [0.0, 10.0] {
            areas.push(
                Bounds {
                    min_x: x - 1.0,
                    max_x: x + 1.0,
                    min_z: -1.0,
                    max_z: 1.0,
                },
                None,
            );
        }
        let mut app = pursuit_app(areas);
        let (assailant, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0));

        advance(&mut app, 0.5);

        assert_eq!(
            app.world().get::<Transform>(assailant).unwrap().translation,
            Vec3::ZERO,
            "no route must not fall back to walking through station walls"
        );
        assert!(app
            .world()
            .get::<Pursuit>(assailant)
            .unwrap()
            .trail
            .is_empty());
    }

    #[test]
    fn an_assailant_cannot_hit_a_chemist_through_a_nearby_wall() {
        let mut areas = WalkableAreas::default();
        areas.push(
            Bounds {
                min_x: -1.0,
                max_x: 0.0,
                min_z: -1.0,
                max_z: 1.0,
            },
            None,
        );
        areas.push(
            Bounds {
                min_x: 0.5,
                max_x: 1.5,
                min_z: -1.0,
                max_z: 1.0,
            },
            None,
        );
        let mut app = pursuit_app(areas);
        let (assailant, chemist) = spawn_pursuit_pair(
            &mut app,
            Vec3::new(-0.25, 0.0, 0.0),
            Vec3::new(0.75, 0.0, 0.0),
        );
        app.world_mut()
            .get_mut::<Pursuit>(assailant)
            .unwrap()
            .cooldown = 0.0;

        advance(&mut app, 0.1);

        assert_eq!(
            app.world().get::<Body>(chemist).unwrap().0.total(),
            Units::ZERO,
            "straight-line reach must not punch through a wall when navigation has no route"
        );
    }

    fn corridor(min_x: f32, max_x: f32) -> Bounds {
        Bounds {
            min_x,
            max_x,
            min_z: -1.0,
            max_z: 1.0,
        }
    }

    /// Two rooms with no route between them.
    fn cut_off() -> WalkableAreas {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-1.0, 1.0), None);
        areas.push(corridor(4.0, 6.0), None);
        areas
    }

    fn wait(app: &mut App, seconds: f32) {
        let steps = (seconds / 0.25).ceil() as usize;
        for _ in 0..steps {
            advance(app, 0.25);
        }
    }

    fn give_up_seconds() -> f32 {
        script().showdown.give_up_seconds
    }

    #[test]
    fn a_hunter_that_loses_its_target_gives_up() {
        let mut app = pursuit_app(cut_off());
        let (hunter, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0));
        wait(&mut app, give_up_seconds() - 1.0);
        assert!(app.world().get::<Pursuit>(hunter).is_some(), "not yet");
        wait(&mut app, 1.5);
        assert!(app.world().get::<Pursuit>(hunter).is_none());
        assert!(
            app.world().get::<AggroCooldown>(hunter).is_some(),
            "a hunter that gave up must not re-notice on the next tick"
        );
    }

    #[test]
    fn a_hunter_that_can_still_route_to_its_target_keeps_going() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-1.0, 20.0), None);
        let mut app = pursuit_app(areas);
        let (hunter, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0));
        // Standing still, so only the leash decides.
        *app.world_mut().get_mut::<Pursuit>(hunter).unwrap() = Pursuit::new(0.0, 10.0, 8);
        wait(&mut app, give_up_seconds() + 2.0);
        assert!(app.world().get::<Pursuit>(hunter).is_some());
    }

    #[test]
    fn a_targeted_hunt_ignores_the_closer_chemist() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-10.0, 10.0), None);
        let mut app = pursuit_app(areas);
        let (hunter, _closer) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0));
        let wanted = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Transform::from_xyz(-8.0, 0.0, 0.0),
            ))
            .id();
        *app.world_mut().get_mut::<Pursuit>(hunter).unwrap() =
            Pursuit::new(3.0, 10.0, 8).at(wanted);
        advance(&mut app, 0.3);
        assert!(
            app.world().get::<Transform>(hunter).unwrap().translation.x < 0.0,
            "walks toward whoever it is after, not whoever is nearest"
        );
    }

    #[test]
    fn only_a_named_hunt_goes_after_someone_who_is_not_a_chemist() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-10.0, 10.0), None);
        let mut app = pursuit_app(areas);
        let (hunter, chemist) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(8.0, 0.0, 0.0));
        // A crew body right beside the hunter: no Chemist, so no hunt by default.
        let crew = app
            .world_mut()
            .spawn((Body::default(), Transform::from_xyz(-3.0, 0.0, 0.0)))
            .id();
        advance(&mut app, 0.3);
        assert!(app.world().get::<Transform>(hunter).unwrap().translation.x > 0.0);
        app.world_mut().entity_mut(chemist).despawn();
        *app.world_mut().get_mut::<Pursuit>(hunter).unwrap() = Pursuit::new(3.0, 10.0, 8).at(crew);
        advance(&mut app, 0.3);
        assert!(
            app.world().get::<Transform>(hunter).unwrap().translation.x < 0.5,
            "a named target is hunted whoever they are"
        );
    }

    #[test]
    fn stimulants_speed_a_hunter_up_and_sedatives_slow_it_down() {
        let ground_covered = |status: Option<(chem_sim::StatusKind, f32)>| {
            let mut areas = WalkableAreas::default();
            areas.push(corridor(-1.0, 20.0), None);
            let mut app = pursuit_app(areas);
            let (hunter, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(15.0, 0.0, 0.0));
            let mut blood = Bloodstream::default();
            if let Some((kind, intensity)) = status {
                blood.0.add_status(kind, 30.0, intensity);
            }
            app.world_mut().entity_mut(hunter).insert(blood);
            advance(&mut app, 0.5);
            app.world().get::<Transform>(hunter).unwrap().translation.x
        };
        let sober = ground_covered(None);
        let stimulated = ground_covered(Some((chem_sim::StatusKind::Hastened, 2.0)));
        let sedated = ground_covered(Some((chem_sim::StatusKind::Sedated, 1.0)));
        assert!(stimulated > sober * 1.3, "{stimulated} vs {sober}");
        assert!(sedated < sober * 0.8, "{sedated} vs {sober}");
    }

    #[test]
    fn an_assailant_is_relentless() {
        let mut app = pursuit_app(cut_off());
        let (hunter, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0));
        *app.world_mut().get_mut::<Pursuit>(hunter).unwrap() =
            Pursuit::new(3.0, 10.0, 8).relentless();
        wait(&mut app, give_up_seconds() * 2.0);
        assert!(app.world().get::<Pursuit>(hunter).is_some());
    }

    #[test]
    fn concealment_shortens_the_leash() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-1.0, 20.0), None);
        let mut app = pursuit_app(areas);
        let (hunter, target) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0));
        *app.world_mut().get_mut::<Pursuit>(hunter).unwrap() = Pursuit::new(0.0, 10.0, 8);
        let mut blood = Bloodstream::default();
        blood
            .0
            .add_status(chem_sim::StatusKind::Obscured, 60.0, 1.0);
        app.world_mut().entity_mut(target).insert(blood);
        wait(&mut app, give_up_seconds() + 1.0);
        assert!(
            app.world().get::<Pursuit>(hunter).is_none(),
            "ten metres is inside the leash, but not for someone this hard to see"
        );
    }

    #[test]
    fn giving_up_does_not_instantly_re_aggro_a_cult_guard() {
        let mut app = pursuit_app(cut_off());
        app.add_systems(
            Update,
            (crate::cult::aggro_cultists, tick_aggro_cooldowns).after(run_pursuers),
        );
        let (hunter, target) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0));
        app.world_mut()
            .entity_mut(hunter)
            .remove::<Assailant>()
            .insert(crate::cult::Cultist {
                wards_incident: Some(0),
                tier: crate::cult::CultistTier::Watching,
            });
        app.world_mut()
            .entity_mut(target)
            .insert(Bloodstream::default());
        wait(&mut app, give_up_seconds() + 0.5);
        assert!(app.world().get::<Pursuit>(hunter).is_none());
        wait(&mut app, 1.0);
        assert!(
            app.world().get::<Pursuit>(hunter).is_none(),
            "five metres through a wall is inside the notice radius, but the cooldown holds"
        );
        wait(&mut app, AGGRO_COOLDOWN_SECONDS);
        assert!(
            app.world().get::<Pursuit>(hunter).is_some(),
            "once the cooldown runs out, a guard still notices whoever is close"
        );
    }

    #[test]
    fn a_utility_agent_hands_ownership_back_when_it_gives_up() {
        use crate::utility_ai::{ControlOwner, LocomotionOwner};
        let mut app = pursuit_app(cut_off());
        let (hunter, _) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0));
        app.world_mut().entity_mut(hunter).insert((
            Body::default(),
            Bloodstream::default(),
            crate::utility_ai::UtilityControlBundle::new(crate::utility_ai::UtilityAgent::new(
                7, 0,
            )),
        ));
        *app.world_mut().get_mut::<ControlOwner>(hunter).unwrap() = ControlOwner::Pursuit;
        *app.world_mut().get_mut::<LocomotionOwner>(hunter).unwrap() = LocomotionOwner::Pursuit;
        wait(&mut app, give_up_seconds() + 0.5);
        assert!(app.world().get::<Pursuit>(hunter).is_none());
        assert_eq!(
            app.world().get::<ControlOwner>(hunter),
            Some(&ControlOwner::UtilityAction)
        );
        assert_eq!(
            app.world().get::<LocomotionOwner>(hunter),
            Some(&LocomotionOwner::None)
        );
    }

    /// The direction a crew model faces, under `walk_route`'s convention.
    fn facing(app: &App, entity: Entity) -> Vec3 {
        app.world().get::<Transform>(entity).unwrap().rotation * Vec3::Z
    }

    #[test]
    fn a_hunter_faces_the_way_it_walks_and_squares_up_to_its_target() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-1.0, 20.0), None);
        let mut app = pursuit_app(areas);
        let (hunter, target) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0));
        // Spawned facing away from its target, the way the screenshot showed.
        app.world_mut()
            .get_mut::<Transform>(hunter)
            .unwrap()
            .rotation = Quat::from_rotation_y(std::f32::consts::PI);
        advance(&mut app, 0.1);
        assert!(
            facing(&app, hunter).x > 0.99,
            "walking +X must face +X, got {:?}",
            facing(&app, hunter)
        );

        // Put the target in reach off to one side; it turns to face them.
        let beside =
            app.world().get::<Transform>(hunter).unwrap().translation + Vec3::new(0.0, 0.0, 0.8);
        app.world_mut()
            .get_mut::<Transform>(target)
            .unwrap()
            .translation = beside;
        advance(&mut app, 0.3);
        assert!(
            facing(&app, hunter).z > 0.9,
            "got {:?}",
            facing(&app, hunter)
        );
    }

    #[test]
    fn downing_the_chemist_ends_the_hunt_and_sends_a_guard_home() {
        let mut areas = WalkableAreas::default();
        areas.push(corridor(-1.0, 20.0), None);
        let mut app = pursuit_app(areas);
        let post = Vec3::new(15.0, 0.0, 0.0);
        let (hunter, chemist) = spawn_pursuit_pair(&mut app, Vec3::ZERO, Vec3::X * 0.8);
        let (finale, _) = spawn_pursuit_pair(&mut app, Vec3::X * 2.0, Vec3::X * 0.8);
        app.world_mut().entity_mut(hunter).insert(Home(post));
        *app.world_mut().get_mut::<Pursuit>(finale).unwrap() =
            Pursuit::new(3.0, 10.0, 8).relentless();
        advance(&mut app, 0.1);
        assert!(
            app.world().get::<Pursuit>(hunter).is_some(),
            "still up: still hunted"
        );

        // Every chemist in this fixture goes down.
        let mut bodies = app.world_mut().query_filtered::<&mut Body, With<Chemist>>();
        for mut body in bodies.iter_mut(app.world_mut()) {
            body.0.collapsed = true;
        }
        let hits_before = app.world().get::<Body>(chemist).unwrap().0.total();
        advance(&mut app, 0.1);

        assert!(
            app.world().get::<Pursuit>(hunter).is_none(),
            "the hunt is over"
        );
        assert!(app.world().get::<AggroCooldown>(hunter).is_some());
        assert!(
            app.world().get::<crate::crew::Errand>(hunter).is_some(),
            "a stationed guard walks back to its post"
        );
        app.add_message::<crate::crew::ErrandResolved>()
            .add_systems(Update, crate::crew::run_errands);
        let quit_at = app.world().get::<Transform>(hunter).unwrap().translation;
        for _ in 0..10 {
            advance(&mut app, 0.1);
        }
        let walked = app.world().get::<Transform>(hunter).unwrap().translation;
        assert!(
            walked.x > quit_at.x + 0.5,
            "heading home toward {post}: {quit_at} -> {walked}"
        );
        assert!(
            app.world().get::<Pursuit>(finale).is_some(),
            "a relentless finale fighter stays; the showdown resolves itself"
        );
        assert_eq!(
            app.world().get::<Body>(chemist).unwrap().0.total(),
            hits_before,
            "nobody keeps hitting someone who is already down"
        );
    }
    #[test]
    fn cult_finale_promotion_preserves_target_route_cooldown_and_existing_windup() {
        let target = Entity::from_bits(42);
        let mut pursuit = Pursuit::new(2.0, 7.0, 5).at(target);
        pursuit.cooldown = 1.7;
        pursuit.attack_announced = true;
        pursuit.trail.plan(None, Vec3::ZERO, Vec3::X);
        let route = pursuit.trail.remaining(Vec3::ZERO);
        pursuit.promote_cult_finale();
        assert_eq!(pursuit.target, Some(target));
        assert_eq!(pursuit.cooldown, 1.7);
        assert!(pursuit.attack_announced && pursuit.telegraph_attacks && !pursuit.leashed);
        assert_eq!(pursuit.notice_remaining, 0.0);
        assert_eq!(pursuit.trail.remaining(Vec3::ZERO), route);
    }
}
