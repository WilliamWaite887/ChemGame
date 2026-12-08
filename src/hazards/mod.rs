//! What chemistry does to the room.
//!
//! This is the consumer for reaction effects: it turns a line in a reaction's
//! data into a cloud hanging in the lab, a bang that takes the glassware, or a
//! force pulse that moves and disorients nearby bodies.
//!
//! Everything here is server-authoritative. Clouds replicate as entities, so no
//! `*Sync` message is needed; the *feel* of being caught in a blast is a
//! separate presentation-only message, because a screen flash is not state.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_common_assets::ron::RonAssetPlugin;
use bevy_replicon::prelude::*;
use chem_sim::body::{blast_radius, explosion_damage};
use chem_sim::{PulseKind, ReactionEffect, Route, Solution, Units};
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use crate::net::is_authority;

use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body, MetabolismClock};
use crate::chem_data::ChemDb;
use crate::chem_world::{
    assess_exposure, order_authorizes_dose, ChemicalExposure, ChemicallyReactive, ExposureSource,
};
use crate::containers::{ArmedCharge, Container, HeldBy, InSlot, InSlotB};
use crate::lab::{CrisisSpots, MapReady, Solid, WalkableAreas};
use crate::machines::{Machine, ReactionsFired};
use crate::radio::{RadioEntry, RadioLog};
use crate::AppState;

/// Share of the batch a smoking reaction vents into the room.
///
/// Smoke that costs nothing is a light show. Taking a share of the beaker means
/// a reaction that smokes is a reaction you have to plan around, and a bigger
/// batch makes thicker, more potent smoke. A 40u batch vents 10u, what the old
/// flat payload was.
const SMOKE_SHARE: f64 = 0.25;

/// The share of `solution` a smoking reaction takes with it.
fn smoke_share(solution: &Solution) -> Units {
    Units::from_f64(solution.total_volume().as_f32() as f64 * SMOKE_SHARE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactionSource {
    Container,
    Buffer,
    Stomach,
    Blood,
    Puddle,
}

#[derive(Clone, Copy, Debug)]
pub struct ReactionOrigin {
    pub kind: ReactionSource,
    pub position: Vec3,
    pub owner: Option<Entity>,
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ReactionHazards;

pub struct HazardPlugin;

impl Plugin for HazardPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(RonAssetPlugin::<HazardScript>::new(&["hazards.ron"]))
            .add_message::<ChemicalExposure>()
            .add_message::<ChemicalImpulse>()
            .add_message::<ElectricalPulse>()
            .add_message::<ReactionImpact>()
            .add_message::<EmitWorldSfx>()
            .add_server_message::<HazardFelt>(Channel::Ordered)
            .init_resource::<IncidentSchedule>()
            .add_systems(Startup, start_loading_hazards)
            .add_systems(
                Update,
                (
                    (
                        spawn_hazards
                            .in_set(ReactionHazards)
                            .before(crate::utility_ai::UtilityAiSet::Observe),
                        apply_electrical_pulses.before(crate::utility_ai::UtilityAiSet::Observe),
                        // Forced motion is an explicit post-navigation
                        // override. Utility routes, errands and Medical
                        // attachment finish first, then the blast displacement
                        // wins deterministically instead of racing a second
                        // Transform writer.
                        apply_chemical_impulses
                            .after(crate::utility_ai::UtilityAiSet::Navigate)
                            .before(crate::utility_ai::UtilityAiSet::Attach),
                        expose_to_smoke,
                    )
                        .chain()
                        .run_if(is_authority),
                    // Held through the station director's opening; see
                    // `schedule_incidents`.
                    (schedule_incidents, run_incidents)
                        .chain()
                        .run_if(crate::session::career_session)
                        .run_if(is_authority)
                        .run_if(resource_exists::<MapReady>),
                    // Presentation, so not authority-gated: a joining client
                    // builds its own from the replicated data. Smoke is drawn
                    // by `air::volume`.
                    build_hazard_visuals,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

// ---------------------------------------------------------------------------
// Scripted incidents
// ---------------------------------------------------------------------------

/// `assets/data/station.hazards.ron`, as written.
#[derive(Asset, TypePath, Deserialize)]
pub struct HazardScript {
    pub gap_seconds: (f32, f32),
    pub warning_seconds: f32,
    pub incidents: Vec<IncidentDef>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct IncidentDef {
    pub id: String,
    /// Semantic map marker where this incident manifests. The loaded map owns
    /// its actual coordinates, so rearranging the station cannot leave a
    /// hazard behind in the old lab footprint.
    pub spot: String,
    pub radius: f32,
    pub duration: f32,
    pub warning: String,
    pub onset: String,
    pub intensity: f32,
    /// The tint of the sphere the player actually sees, so a radiation leak and
    /// a coolant vent are told apart at a glance rather than by reading the
    /// radio. Defaulted so an incident that omits it still parses.
    #[serde(default = "default_hazard_color")]
    pub color: (f32, f32, f32),
    /// Whether this is a *radiation* incident, which is what trips the lab's
    /// rad klaxon (`audio::sync_radiation_alarm`) for as long as it runs.
    ///
    /// Narrower than "does it hurt you": every incident doses whoever stands
    /// in it, the coolant vent included, and that is deliberately untouched
    /// here. Only the leak sets off a counter. Defaulted to `false` so a new
    /// incident is silent until its data says otherwise, rather than
    /// inheriting an alarm nobody authored.
    #[serde(default)]
    pub radiological: bool,
}

/// Hazard amber, for an incident whose data does not pick a colour.
fn default_hazard_color() -> (f32, f32, f32) {
    (0.95, 0.65, 0.15)
}

#[derive(Resource)]
struct PendingHazardScript(Handle<HazardScript>);

/// When the next incident is due, and which one is running.
#[derive(Resource, Default)]
pub struct IncidentSchedule {
    /// `None` until the first one is scheduled for this shift.
    next_in: Option<f32>,
    warning_in: Option<f32>,
    pending: Option<IncidentDef>,
}

impl IncidentSchedule {
    pub(crate) fn warning_pending(&self) -> bool {
        self.warning_in.is_some()
    }
}

/// A hazard currently affecting part of the room.
///
/// An entity rather than a resource so replication carries it — the same reason
/// smoke clouds are entities.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct ActiveHazard {
    pub radius: f32,
    pub remaining: f32,
    pub intensity: f32,
    /// Carried on the replicated component rather than looked up from the
    /// script, so a joining client can build the sphere from the entity alone —
    /// it has no `IncidentDef` to consult, and the authority is the only peer
    /// that ever reads the hazard script.
    pub color: (f32, f32, f32),
    /// See [`IncidentDef::radiological`]. Carried across the wire for the same
    /// reason `color` is: the klaxon is presentation, both chemists are in the
    /// same room, and the client has no script to ask.
    pub radiological: bool,
}

fn start_loading_hazards(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(PendingHazardScript(assets.load("data/station.hazards.ron")));
}

/// Picks an incident, warns the lab, then starts it.
fn schedule_incidents(
    mut commands: Commands,
    time: Res<Time>,
    // Nothing goes wrong on its own during the director's opening: that is
    // where a player learns the loop.
    shift: Option<Res<crate::orders::Shift>>,
    scripts: Res<Assets<HazardScript>>,
    pending: Option<Res<PendingHazardScript>>,
    mut schedule: ResMut<IncidentSchedule>,
    spots: Res<CrisisSpots>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(script) = pending.and_then(|handle| scripts.get(&handle.0)) else {
        return;
    };
    if shift.as_deref().is_some_and(crate::arc::director::opening) {
        return;
    }
    let dt = time.delta_secs();

    let mut rng = rand::rng();

    // First call past the opening: put one on the clock.
    if schedule.next_in.is_none() {
        schedule.next_in = Some(rng.random_range(script.gap_seconds.0..=script.gap_seconds.1));
        return;
    }

    // A warning already given: count down to the incident itself.
    if let Some(warning) = schedule.warning_in {
        let warning = warning - dt;
        if warning > 0.0 {
            schedule.warning_in = Some(warning);
            return;
        }
        schedule.warning_in = None;
        let Some(def) = schedule.pending.take() else {
            return;
        };
        schedule.next_in = Some(rng.random_range(script.gap_seconds.0..=script.gap_seconds.1));
        let Some(transform) = spots.get(&def.spot) else {
            error!(
                "hazard '{}' names missing crisis spot '{}'; skipping",
                def.id, def.spot
            );
            return;
        };

        commands.spawn((
            ActiveHazard {
                radius: def.radius,
                remaining: def.duration,
                intensity: def.intensity,
                color: def.color,
                radiological: def.radiological,
            },
            transform,
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
        radio.push(
            RadioEntry::new(crate::radio::RadioChannel::Lab, def.onset.clone())
                .negative()
                .urgent(),
        );
        info!("hazard: {} for {}s", def.id, def.duration);
        return;
    }

    let due = schedule.next_in.unwrap_or_default() - dt;
    if due > 0.0 {
        schedule.next_in = Some(due);
        return;
    }

    let Some(def) = script.incidents.choose(&mut rng) else {
        return;
    };
    radio.push(
        RadioEntry::new(crate::radio::RadioChannel::Engineering, def.warning.clone())
            .speaker("Tech Lindqvist")
            .negative()
            .urgent(),
    );
    schedule.warning_in = Some(script.warning_seconds);
    schedule.pending = Some(def.clone());
}

/// Irradiates whoever is standing in an active hazard, and expires it.
fn run_incidents(
    mut commands: Commands,
    time: Res<Time>,
    clock: Res<MetabolismClock>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    mut hazards: Query<(Entity, &mut ActiveHazard, &Transform)>,
    mut bodies: Query<
        (&Transform, &mut Bloodstream, &crate::player::Chemist),
        Without<ActiveHazard>,
    >,
) {
    let dt = time.delta_secs();
    for (entity, mut hazard, hazard_transform) in &mut hazards {
        hazard.remaining -= dt;
        if hazard.remaining <= 0.0 {
            commands.entity(entity).despawn();
            continue;
        }
        // Dosing rides the metabolism beat so it accrues at a rate a player can
        // reason about rather than one per rendered frame.
        if !clock.0.just_finished() {
            continue;
        }

        if let Some(sounds) = &mut sounds {
            sounds.write(EmitWorldSfx::new(
                Sfx::RadiationPulse,
                hazard_transform.translation,
            ));
        }

        for (body_transform, mut blood, chemist) in &mut bodies {
            if body_transform
                .translation
                .distance(hazard_transform.translation)
                > hazard.radius
            {
                continue;
            }
            // Topped up while you stand in it and decaying once you leave, so
            // walking out is a real answer and dosing hyronalin is the other.
            blood.0.add_status(
                chem_sim::StatusKind::Irradiated,
                chem_sim::body::TICK_SECONDS * 2.0,
                hazard.intensity,
            );
            felt.write(ToClients {
                targets: SendTargets::Single(chemist.client),
                message: HazardFelt {
                    kind: HazardKind::Radiation,
                    strength: hazard.intensity,
                    from: None,
                },
            });
        }
    }
}

/// A release of smoke: where it came from and how it enters the air.
///
/// Immutable once spawned, so it crosses the wire once. Every peer feeds it to
/// its own `air::AirSim`, which spreads, carries and thins it; how long it
/// takes to emit comes from `station.air.ron` by `kind`.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SmokeCloud {
    pub kind: SmokeKind,
    /// Radius of the disc it is released into, metres.
    pub footprint: f32,
}

/// What let the smoke out, which sets how long the release lasts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SmokeKind {
    /// A smoking reaction venting part of its batch.
    Reaction,
    /// A spilled reagent that releases smoke, for as long as it keeps going.
    Spill { seconds: f32 },
    /// A Smoke Projector emptied in one go.
    Projector,
    /// A dose poured into a duct, coming out of a supply vent.
    Duct,
    /// The showdown breach, on its beat.
    Siege,
    /// Smoke with no chemistry in it: something to hide behind.
    Obscurant,
    /// A faint haze with no chemistry in it (`arc::tells`): seen in its own
    /// `tint`, never breathed, and it clogs a scrubber with growth.
    Haze {
        units: f32,
        seconds: f32,
        tint: [f32; 3],
    },
}

/// Smoke nobody let out: an equipment fault. It hurts like any other, but
/// the people it reaches do not count it against anyone. Host only.
#[derive(Component)]
pub struct Accidental;

/// What is in a cloud. A cloud is a solution with a position.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct SmokePayload(pub Solution);

/// Who was holding the vessel when it vented, when attributable.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SmokeOwner(#[entities] pub Option<Entity>);

/// Releases smoke at `origin`. Every source goes through here. `owner` is
/// `None` when nobody can be blamed for it, such as a dose vented through an
/// unwatched air duct. An empty payload only makes sense for an obscurant.
pub(crate) fn spawn_smoke(
    commands: &mut Commands,
    kind: SmokeKind,
    footprint: f32,
    payload: Solution,
    owner: Option<Entity>,
    origin: Vec3,
) -> Option<Entity> {
    if payload.is_empty() && !matches!(kind, SmokeKind::Obscurant | SmokeKind::Haze { .. }) {
        return None;
    }
    Some(
        commands
            .spawn((
                SmokeCloud { kind, footprint },
                SmokePayload(payload),
                SmokeOwner(owner),
                Transform::from_translation(origin),
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ))
            .id(),
    )
}

/// Marks the rendered smoke volume so the interaction raycast can ignore it.
///
/// Without this the whole lab becomes unusable the first time anything smokes:
/// the volume has a mesh, so it sits between the crosshair and every machine in
/// the room.
#[derive(Component)]
pub struct SmokeVisual;

/// Something happened to you that the screen should react to.
///
/// Presentation only — the damage itself already arrived through the replicated
/// [`Body`]. This is the flash and the shake, which are not state and must not
/// be replicated as such.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct HazardFelt {
    pub kind: HazardKind,
    pub strength: f32,
    /// Where it came from, when that is a someone rather than a room: the
    /// flash leans toward this side of the screen.
    pub from: Option<Vec3>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HazardKind {
    Blast,
    Smoke,
    Radiation,
    /// A rogue officer turning physical — see
    /// `rogue_security::expire_rogue_encounters`. The one non-chemistry
    /// source of `HazardFelt`, added for exactly the same reason every
    /// other one exists: the damage already arrived through the replicated
    /// `Body`, and this is only the screen reacting to it.
    Assault,
}

/// One authority-owned displacement generated by a chemical pulse.
///
/// Kept as a message between the effect consumer and the movement system so
/// several vessels going off in one frame accumulate instead of overwriting a
/// temporary component on the same body.
#[derive(Message, Clone, Copy, Debug)]
struct ChemicalImpulse {
    target: Entity,
    displacement: Vec3,
}

/// One resolved reaction's heat and blast, folded, at where it went off.
/// Authority-local; `blob` reads it to burn and blast tissue.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct ReactionImpact {
    pub(crate) origin: Vec3,
    pub(crate) blast: f32,
    pub(crate) burn: f32,
}

/// Also read by `rogue_ai`, whose fixtures an EMP silences.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct ElectricalPulse {
    pub(crate) origin: Vec3,
    pub(crate) emp_power: f32,
    pub(crate) arc_power: f32,
}

#[derive(SystemParam)]
struct HazardMessages<'w> {
    felt: MessageWriter<'w, ToClients<HazardFelt>>,
    impulses: MessageWriter<'w, ChemicalImpulse>,
    electrical: MessageWriter<'w, ElectricalPulse>,
    impacts: MessageWriter<'w, ReactionImpact>,
}

/// Share of a blast's reach, from the centre, that knocks people down.
const BLAST_KNOCKDOWN_SHARE: f32 = 0.6;

fn pulse_radius(power: f32) -> f32 {
    (1.5 + power.sqrt() * 1.25).clamp(1.5, 8.0)
}

fn pulse_falloff(power: f32, distance: f32) -> f32 {
    (1.0 - distance / pulse_radius(power)).clamp(0.0, 1.0)
}

fn pulse_displacement(origin: Vec3, position: Vec3, power: f32, inward: bool) -> Vec3 {
    let mut offset = position - origin;
    offset.y = 0.0;
    let distance = offset.length();
    let falloff = pulse_falloff(power, distance);
    if falloff <= 0.0 {
        return Vec3::ZERO;
    }
    let direction = if distance <= f32::EPSILON {
        if inward {
            return Vec3::ZERO;
        }
        Vec3::X
    } else {
        offset / distance
    };
    let travel = (0.5 + power.sqrt() * 0.65).clamp(0.5, 3.0) * falloff;
    direction * travel * if inward { -1.0 } else { 1.0 }
}

/// The room position of a container, following its holder if it is being
/// carried.
///
/// A held container's own `Transform` is only meaningful on the client holding
/// it — the server never moves it, because `carry_held_containers` is a local
/// presentation trick. So a beaker that goes off in your hand has to be located
/// by finding the hand.
fn container_context(
    container: Entity,
    transforms: &Query<&Transform>,
    held: &Query<&HeldBy>,
    slots: &Query<&InSlot>,
    slots_b: &Query<&InSlotB>,
    machines: &Query<&Machine>,
    armed: &Query<&ArmedCharge>,
) -> Option<(Vec3, Option<Entity>)> {
    if let Ok(holder) = held.get(container) {
        return transforms
            .get(holder.0)
            .ok()
            .map(|transform| (transform.translation, Some(holder.0)));
    }
    // Explicit agitation can run inside the machine's internal chamber.
    // Its effects still originate at the workstation and belong to its operator.
    if let Ok(machine) = machines.get(container) {
        return transforms
            .get(container)
            .ok()
            .map(|transform| (transform.translation, machine.in_use_by));
    }
    let machine = slots
        .get(container)
        .ok()
        .map(|slot| slot.0)
        .or_else(|| slots_b.get(container).ok().map(|slot| slot.0));
    if let Some(machine_entity) = machine {
        let origin = transforms.get(machine_entity).ok()?.translation;
        let operator = machines
            .get(machine_entity)
            .ok()
            .and_then(|machine| machine.in_use_by);
        return Some((origin, operator));
    }
    transforms.get(container).ok().map(|transform| {
        (
            transform.translation,
            armed.get(container).ok().map(|charge| charge.owner),
        )
    })
}

/// Turns reported effects into things in the room.
#[derive(SystemParam)]
struct ReactionSolutions<'w, 's> {
    containers: Query<'w, 's, &'static mut Container>,
    bench_slots: Query<'w, 's, &'static crate::bench::InBench>,
    buffers: Query<'w, 's, &'static mut crate::machines::Buffer>,
    puddles: Query<'w, 's, (Entity, &'static mut crate::chem_world::ChemicalPuddle)>,
    solids: Query<'w, 's, (&'static Transform, &'static crate::lab::Solid)>,
}

/// How many spills an exploding vessel's leftovers land as, at most.
const SPRAY_SPLATS: usize = 6;

/// Flings what was left in an exploded vessel out across the floor as several
/// spills, so a beaker of acid or fuel that goes off leaves its contents
/// behind. A splat that would cross a wall lands short instead.
fn spray_contents(
    commands: &mut Commands,
    mut contents: Solution,
    origin: Vec3,
    reach: f32,
    owner: Option<Entity>,
    solids: &Query<(&Transform, &crate::lab::Solid)>,
) {
    let total = contents.total_volume();
    if !total.is_positive() {
        return;
    }
    let splats = ((total.as_f32() / 8.0).ceil() as usize).clamp(2, SPRAY_SPLATS);
    let share = Units::from_f64(total.as_f64() / splats as f64);
    for index in 0..splats {
        let portion = if index + 1 == splats {
            contents.split(contents.total_volume())
        } else {
            contents.split(share)
        };
        // Deterministic spread: evenly round the blast, alternating near and far.
        let angle = index as f32 / splats as f32 * std::f32::consts::TAU + 0.4;
        let throw = reach * if index % 2 == 0 { 0.25 } else { 0.5 };
        let mut target = origin + Vec3::new(angle.cos(), 0.0, angle.sin()) * throw;
        if !crate::interaction::clear_line(origin, target, solids) {
            target = origin + (target - origin).normalize_or_zero() * 0.3;
        }
        crate::chem_world::spawn_puddle(commands, portion, target, owner);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_hazards(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut reports: MessageReader<ReactionsFired>,
    mut messages: HazardMessages,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    mut radio: ResMut<RadioLog>,
    transforms: Query<&Transform>,
    held: Query<&HeldBy>,
    slots: Query<&InSlot>,
    slots_b: Query<&InSlotB>,
    machines: Query<&Machine>,
    armed: Query<&ArmedCharge>,
    mut solutions: ReactionSolutions,
    mut bodies: Query<(
        Entity,
        &mut Body,
        Option<&mut Bloodstream>,
        Option<&crate::player::Chemist>,
    )>,
    doors: Query<(Entity, &Transform), With<crate::door::Door>>,
    breachable: Query<(Entity, &Transform), (With<ChemicallyReactive>, Without<crate::door::Door>)>,
) {
    for report in reports.read() {
        if report.effects.is_empty() {
            continue;
        }

        // A chain can fire the same reaction more than once in one resolve, so
        // fold before acting: one cloud at the widest radius, one blast at the
        // combined power. Otherwise a two-step recipe smokes twice.
        let mut radius: f32 = 0.0;
        let mut power: f32 = 0.0;
        let mut push_power: f32 = 0.0;
        let mut pull_power: f32 = 0.0;
        let mut concuss_power: f32 = 0.0;
        let mut emp_power: f32 = 0.0;
        let mut arc_power: f32 = 0.0;
        let mut burn_power: f32 = 0.0;
        for effect in &report.effects {
            match effect {
                ReactionEffect::Burn(strength) => burn_power += strength,
                ReactionEffect::Smoke(spread) => radius = radius.max(*spread),
                ReactionEffect::Explosion(strength) => power += strength,
                ReactionEffect::Pulse {
                    kind: PulseKind::Push,
                    power,
                } => push_power += power,
                ReactionEffect::Pulse {
                    kind: PulseKind::Pull,
                    power,
                } => pull_power += power,
                ReactionEffect::Pulse {
                    kind: PulseKind::Concuss,
                    power,
                } => concuss_power += power,
                // Profiles are resolved to concrete energy inside chem_sim;
                // receiving one here would indicate a malformed report.
                ReactionEffect::ExplosionProfile { .. } | ReactionEffect::PulseProfile { .. } => {}
                ReactionEffect::Emp(power) => emp_power += power,
                ReactionEffect::Electric(power) => arc_power += power,
                ReactionEffect::EmpProfile { .. } | ReactionEffect::ElectricProfile { .. } => {}
                ReactionEffect::Heat(_) => {}
            }
        }

        let context = report.source.map(|s| (s.position, s.owner)).or_else(|| {
            container_context(
                report.container,
                &transforms,
                &held,
                &slots,
                &slots_b,
                &machines,
                &armed,
            )
        });
        let Some((origin, operator)) = context else {
            continue;
        };
        let kind = report.source.map_or_else(
            || {
                if solutions.buffers.contains(report.container) {
                    ReactionSource::Buffer
                } else {
                    ReactionSource::Container
                }
            },
            |s| s.kind,
        );
        if power > 0.0 || burn_power > 0.0 {
            messages.impacts.write(ReactionImpact {
                origin,
                blast: power,
                burn: burn_power,
            });
        }

        if burn_power > 0.0 {
            for (entity, mut body, mut blood, _) in &mut bodies {
                let Ok(transform) = transforms.get(entity) else {
                    continue;
                };
                let distance = transform.translation.distance(origin);
                if distance > 1.5 {
                    continue;
                }
                let previous = body.0.collapsed;
                body.0.apply(chem_sim::Damage::of(
                    chem_sim::DamageKind::Burn,
                    Units::from_f64((burn_power * (1.0 - distance / 1.5)) as f64),
                ));
                if let Some(blood) = blood.as_deref_mut() {
                    blood.0.reconcile_collapse(&mut body.0, previous);
                }
            }
        }

        if radius > 0.0 {
            // The cloud takes a share of the batch with it.
            let payload = if let Ok(mut container) = solutions.containers.get_mut(report.container)
            {
                container.mutate(&db, |s| s.split(smoke_share(s))).0
            } else if let Ok(mut buffer) = solutions.buffers.get_mut(report.container) {
                let share = smoke_share(&buffer.0);
                buffer.0.split(share)
            } else if let Ok((_, mut puddle)) = solutions.puddles.get_mut(report.container) {
                let share = smoke_share(&puddle.solution);
                puddle.solution.split(share)
            } else if let Ok((_, _, Some(mut blood), _)) = bodies.get_mut(report.container) {
                let blood = &mut blood.0;
                match kind {
                    ReactionSource::Stomach => {
                        let share = smoke_share(&blood.stomach);
                        blood.stomach.split(share)
                    }
                    ReactionSource::Blood => {
                        let share = smoke_share(&blood.blood);
                        blood.blood.split(share)
                    }
                    _ => Solution::unbounded(),
                }
            } else {
                Solution::unbounded()
            };

            spawn_smoke(
                &mut commands,
                SmokeKind::Reaction,
                radius,
                payload,
                operator,
                origin,
            );
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    "Something in the chem lab just started venting.",
                )
                .negative()
                .urgent(),
            );
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::HazardSmoke, origin));
            }
        }

        if power > 0.0 {
            crate::stagecraft::blast(&mut commands, origin, power);
            if power >= 1.0 {
                if let Some(sounds) = &mut sounds {
                    sounds.write(EmitWorldSfx::new(Sfx::HazardExplosion, origin));
                }
            }
            let reach = blast_radius(power);
            // Glassware is destroyed; a fixed machine loses only its batch.
            // Either way what was left in it is flung across the floor.
            if kind == ReactionSource::Buffer && power >= 1.0 {
                if let Ok(mut buffer) = solutions.buffers.get_mut(report.container) {
                    let amount = buffer.0.total_volume();
                    let leftovers = buffer.0.split(amount);
                    spray_contents(
                        &mut commands,
                        leftovers,
                        origin,
                        reach,
                        operator,
                        &solutions.solids,
                    );
                }
            } else if kind == ReactionSource::Container && power >= 1.0 {
                if let Ok(mut container) = solutions.containers.get_mut(report.container) {
                    let leftovers = container
                        .mutate(&db, |solution| solution.split(solution.total_volume()))
                        .0;
                    spray_contents(
                        &mut commands,
                        leftovers,
                        origin,
                        reach,
                        operator,
                        &solutions.solids,
                    );
                }
                if !crate::bench::fixed_vessel(solutions.bench_slots.get(report.container).ok()) {
                    if let Ok(mut entity) = commands.get_entity(report.container) {
                        entity.despawn();
                    }
                }
            }

            for (entity, mut body, mut blood, chemist) in &mut bodies {
                let Ok(transform) = transforms.get(entity) else {
                    continue;
                };
                let distance = transform.translation.distance(origin);
                let damage = explosion_damage(power, distance);
                if damage.total().is_zero() {
                    continue;
                }
                let previously_collapsed = body.0.collapsed;
                body.0.apply(damage);
                if let Some(blood) = blood.as_deref_mut() {
                    blood
                        .0
                        .reconcile_collapse(&mut body.0, previously_collapsed);
                    // The inner part of a blast puts you on the floor, and
                    // your head into it.
                    if distance < reach * BLAST_KNOCKDOWN_SHARE && power >= 0.5 {
                        blood.0.add_status(
                            chem_sim::StatusKind::KnockedDown,
                            (0.8 + power * 0.5).min(3.0),
                            1.0,
                        );
                        blood.0.concuss();
                    }
                }
                // ...and throws you away from it. Point blank (a beaker
                // going off in your own hand) throws you backwards.
                let mut away = transform.translation - origin;
                away.y = 0.0;
                let direction = if away.length() < 0.1 {
                    let back = transform.back();
                    Vec3::new(back.x, 0.0, back.z).normalize_or_zero()
                } else {
                    away.normalize()
                };
                let closeness = (1.0 - distance / reach).clamp(0.0, 1.0);
                let travel = (0.6 + power.sqrt() * 0.8).min(3.5) * closeness;
                if travel > 0.05 {
                    messages.impulses.write(ChemicalImpulse {
                        target: entity,
                        displacement: direction * travel,
                    });
                }
                if let Some(chemist) = chemist {
                    messages.felt.write(ToClients {
                        targets: SendTargets::Single(chemist.client),
                        message: HazardFelt {
                            kind: HazardKind::Blast,
                            strength: (1.0 - distance / reach).clamp(0.0, 1.0),
                            from: None,
                        },
                    });
                }
            }

            // The inner half of a blast breaches doors and explicitly
            // reactive scenery. Core machines are not in either query.
            let breach_radius = reach * 0.5;
            // ...and flash-heats every spill it washes over, so a bang beside
            // fuel or thermite lights it.
            for (puddle_entity, mut puddle) in solutions.puddles.iter_mut() {
                if transforms
                    .get(puddle_entity)
                    .is_ok_and(|t| t.translation.distance(origin) <= breach_radius)
                {
                    let temperature = &mut puddle.solution.temperature.0;
                    *temperature = (*temperature + 400.0 * power.min(3.0)).min(2000.0);
                }
            }
            for (entity, transform) in &doors {
                if transform.translation.distance(origin) <= breach_radius {
                    commands
                        .entity(entity)
                        .insert(crate::door::Corroded { strength: 5.0 });
                }
            }
            for (entity, transform) in &breachable {
                if transform.translation.distance(origin) <= breach_radius {
                    commands
                        .entity(entity)
                        .insert(crate::door::Corroded { strength: 5.0 });
                }
            }
            // Trace reactions already have a quiet reaction cue. Do not turn
            // a slow trickle into a station-wide emergency every quantum.
            if power >= 1.0 {
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Lab,
                        "Was that a bang? Chemistry, report.",
                    )
                    .negative()
                    .urgent(),
                );
            }
        }

        let strongest_pulse = push_power.max(pull_power).max(concuss_power);
        if strongest_pulse > 0.0 {
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::HazardExplosion, origin));
            }
            for (entity, _body, mut blood, chemist) in &mut bodies {
                let Ok(transform) = transforms.get(entity) else {
                    continue;
                };
                let position = transform.translation;
                let displacement = pulse_displacement(origin, position, push_power, false)
                    + pulse_displacement(origin, position, pull_power, true);
                if displacement.length_squared() > 0.0 {
                    messages.impulses.write(ChemicalImpulse {
                        target: entity,
                        displacement,
                    });
                }

                let distance = position.distance(origin);
                let concussion = if concuss_power > 0.0 {
                    pulse_falloff(concuss_power, distance)
                } else {
                    0.0
                };
                if concussion > 0.0 {
                    if let Some(blood) = blood.as_deref_mut() {
                        blood.0.add_status(
                            chem_sim::StatusKind::Muted,
                            2.0 + concussion * 4.0,
                            0.5 + concussion,
                        );
                        blood.0.add_status(
                            chem_sim::StatusKind::Unsteady,
                            2.0 + concussion * 3.0,
                            0.5 + concussion,
                        );
                        if concussion >= 0.5 {
                            blood.0.concuss();
                        }
                    }
                }
                if let Some(chemist) = chemist {
                    let strength = pulse_falloff(strongest_pulse, distance);
                    if strength > 0.0 {
                        messages.felt.write(ToClients {
                            targets: SendTargets::Single(chemist.client),
                            message: HazardFelt {
                                kind: HazardKind::Blast,
                                strength,
                                from: None,
                            },
                        });
                    }
                }
            }
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    "A pressure pulse just came out of the chemistry lab.",
                )
                .negative()
                .urgent(),
            );
        }

        if emp_power > 0.0 || arc_power > 0.0 {
            messages.electrical.write(ElectricalPulse {
                origin,
                emp_power,
                arc_power,
            });
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::ElectricalArc, origin));
            }
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Engineering,
                    "Electrical interference just surged out of the chemistry lab.",
                )
                .negative()
                .urgent(),
            );
        }
    }
}

pub(crate) fn electrical_radius(power: f32) -> f32 {
    (2.0 + power.sqrt() * 1.4).clamp(2.0, 9.0)
}

#[allow(clippy::type_complexity)]
fn apply_electrical_pulses(
    mut pulses: MessageReader<ElectricalPulse>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut bodies: Query<(
        &Transform,
        &mut Body,
        Option<&mut Bloodstream>,
        Option<&crate::player::Chemist>,
    )>,
    mut machines: Query<(&Transform, &mut Machine), Without<Body>>,
    mut doors: Query<(&Transform, &mut crate::door::Door), (Without<Body>, Without<Machine>)>,
) {
    for pulse in pulses.read() {
        let equipment_power = pulse.emp_power.max(pulse.arc_power * 0.5);
        if equipment_power > 0.0 {
            let reach = electrical_radius(equipment_power);
            let disable_for = 4.0 + equipment_power.sqrt() * 2.0;
            for (transform, mut machine) in &mut machines {
                if transform.translation.distance(pulse.origin) <= reach {
                    machine.disabled_for = machine.disabled_for.max(disable_for);
                    machine.in_use_by = None;
                }
            }
            for (transform, mut door) in &mut doors {
                if transform.translation.distance(pulse.origin) <= reach {
                    door.disabled_for = door.disabled_for.max(disable_for);
                    door.open = true;
                }
            }
        }

        if pulse.arc_power <= 0.0 {
            continue;
        }
        let reach = electrical_radius(pulse.arc_power);
        for (transform, mut body, mut blood, chemist) in &mut bodies {
            let distance = transform.translation.distance(pulse.origin);
            let falloff = (1.0 - distance / reach).clamp(0.0, 1.0);
            if falloff <= 0.0 {
                continue;
            }
            let previously_collapsed = body.0.collapsed;
            let burn = Units::from_f64(((1.5 + pulse.arc_power.sqrt() * 2.0) * falloff) as f64);
            body.0
                .apply(chem_sim::Damage::of(chem_sim::DamageKind::Burn, burn));
            if let Some(blood) = blood.as_deref_mut() {
                blood
                    .0
                    .add_status(chem_sim::StatusKind::Unsteady, 3.0 + falloff * 3.0, 1.5);
                blood
                    .0
                    .reconcile_collapse(&mut body.0, previously_collapsed);
            }
            if let Some(chemist) = chemist {
                felt.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: HazardFelt {
                        kind: HazardKind::Blast,
                        strength: falloff,
                        from: None,
                    },
                });
            }
        }
    }
}

/// Applies pulse movement after all reaction reports have been consumed, using
/// the same collision resolution as ordinary walking.
fn apply_chemical_impulses(
    mut impulses: MessageReader<ChemicalImpulse>,
    mut bodies: Query<(&mut Transform, Has<crate::player::Chemist>), With<Body>>,
    solids: Query<(&Transform, &Solid), Without<Body>>,
    areas: Option<Res<WalkableAreas>>,
) {
    for impulse in impulses.read() {
        let Ok((mut transform, chemist)) = bodies.get_mut(impulse.target) else {
            continue;
        };
        transform.translation = crate::player::resolve_forced_body_position(
            transform.translation,
            impulse.displacement,
            if chemist {
                crate::player::EYE_HEIGHT
            } else {
                crate::crew::BODY_OFFSET
            },
            solids.iter(),
            areas.as_deref(),
        );
    }
}

/// Breathes every cloud on the metabolism beat.
///
/// A body inhales from the air where it stands: the dose is the local
/// concentration times a breath (`station.air.ron`), so it is strongest at the
/// source, thin at the edges, and gone once the smoke has spread out. What a
/// body inhales is taken out of the air and out of the payload alike, so the
/// cloud runs down the way it always has. Doses too small to matter are not
/// taken at all, which keeps trace smoke from writing exposure records.
///
/// Also where a cloud's chemistry follows the air: whatever diluted or was
/// scrubbed since the last beat leaves the payload, and a cloud that has
/// finished emitting and thinned out is despawned. The payload is marked
/// changed at most once per beat, so it crosses the wire at most every 2 s.
///
/// Crew are dosed too, since M12 gave them a `Body`/`Bloodstream` of their
/// own — a second, disjoint query rather than folding them into the chemist
/// one, because there is no `HazardFelt` to send them: they have no
/// `ClientId` to target, and their side of "the screen reacting" is the
/// `fx::animate_crew_body` wobble/tint watching their `Bloodstream` directly.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn expose_to_smoke(
    mut commands: Commands,
    db: Res<ChemDb>,
    clock: Res<MetabolismClock>,
    tuning: Option<Res<crate::air::AirTuning>>,
    sim: Option<ResMut<crate::air::AirSim>>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut clouds: Query<(
        Entity,
        &mut SmokePayload,
        Option<&SmokeOwner>,
        Has<Accidental>,
    )>,
    mut bodies: Query<(
        Entity,
        &Transform,
        &mut Body,
        &mut Bloodstream,
        &crate::player::Chemist,
    )>,
    mut crew_bodies: Query<
        (Entity, &Transform, &mut Body, &mut Bloodstream),
        (
            With<crate::crew::CrewMember>,
            Without<crate::player::Chemist>,
        ),
    >,
    orders: Query<(
        &crate::orders::Order,
        Has<crate::orders::IllicitOrder>,
        Has<crate::orders::CrisisOrder>,
        Has<crate::orders::CounterOrder>,
    )>,
    crisis_targets: Query<(), With<crate::crisis::CrisisResponse>>,
    mut exposures: MessageWriter<ChemicalExposure>,
) {
    // The clock is ticked by `run_metabolism`; reading `just_finished` here
    // means exposure lands on the same beat.
    if !clock.0.just_finished() {
        return;
    }
    let (Some(tuning), Some(mut sim)) = (tuning, sim) else {
        return;
    };
    let smoke = &tuning.smoke;

    for (cloud, mut payload_ref, owner, accidental) in &mut clouds {
        let Some(id) = sim.plume_of(cloud) else {
            continue;
        };
        let air = &mut sim.air;
        let owner = owner.and_then(|owner| owner.0);
        let payload = &mut payload_ref.bypass_change_detection().0;
        let mut changed = false;

        // Units of chemistry per unit of smoke: 1 for a release, 0 for an
        // obscurant, which is smoke with nothing in it.
        let removed = air.take_removed(id);
        let smoke_units = air.pending(id) + air.airborne(id) + removed;
        let chemistry = payload.total_volume().as_f32();
        let ratio = if smoke_units > 0.0 {
            chemistry / smoke_units
        } else {
            0.0
        };
        let gone = Units::from_f64((removed * ratio) as f64);
        if gone.is_positive() {
            let _ = payload.split(gone);
            changed = true;
        }

        if ratio > 0.0 {
            for (target, at, mut body, mut blood, chemist) in &mut bodies {
                let Some(mut dose) = breathe(air, id, at.translation, ratio, smoke, payload) else {
                    continue;
                };
                changed = true;
                // Inhalation reaches blood more efficiently than a splash, but
                // cannot trigger skin contact or topical repair.
                let snapshot = dose.clone();
                let assessment = assess_exposure(&snapshot, Route::Inhaled, &body, &blood, &db);
                blood.0.receive(&mut dose, Route::Inhaled, &mut body.0, &db);
                let strength = (snapshot.total_volume().as_f32() / 3.0).clamp(0.2, 1.0);
                exposures.write(ChemicalExposure {
                    actor: owner,
                    target,
                    route: Route::Inhaled,
                    source: ExposureSource::Smoke,
                    solution: snapshot,
                    // A cloud attributable to a chemist is consensual for either
                    // member of that chemist's team. Crew authorization is
                    // evaluated separately against their own request below.
                    authorized: owner.is_some(),
                    helpful: assessment.helpful,
                    harmful: assessment.harmful,
                    illicit: assessment.illicit,
                    overdose: assessment.overdose,
                });
                felt.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: HazardFelt {
                        kind: HazardKind::Smoke,
                        strength,
                        from: None,
                    },
                });
            }
            for (target, at, mut body, mut blood) in &mut crew_bodies {
                let Some(mut dose) = breathe(air, id, at.translation, ratio, smoke, payload) else {
                    continue;
                };
                changed = true;
                let snapshot = dose.clone();
                let assessment = assess_exposure(&snapshot, Route::Inhaled, &body, &blood, &db);
                let requested =
                    orders
                        .get(target)
                        .is_ok_and(|(order, illicit, crisis, counter)| {
                            !assessment.overdose
                                && order_authorizes_dose(
                                    &snapshot,
                                    order,
                                    crate::orders::OrderKind::of(illicit, crisis, counter),
                                    &db,
                                )
                        });
                let crisis_care = crisis_targets.contains(target)
                    && assessment.helpful
                    && !assessment.illicit
                    && !assessment.overdose;
                blood.0.receive(&mut dose, Route::Inhaled, &mut body.0, &db);
                exposures.write(ChemicalExposure {
                    actor: owner,
                    target,
                    route: Route::Inhaled,
                    source: ExposureSource::Smoke,
                    solution: snapshot,
                    // An equipment fault did this to them, not anyone they
                    // could hold to account: it hurts, and Medical answers it,
                    // but it is nobody's assault.
                    authorized: owner == Some(target) || requested || crisis_care || accidental,
                    helpful: assessment.helpful,
                    harmful: assessment.harmful,
                    illicit: assessment.illicit,
                    overdose: assessment.overdose,
                });
            }
        }

        if changed {
            payload_ref.set_changed();
        }
        if air.pending(id) <= 0.0 && air.airborne(id) < smoke.spent_below {
            commands.entity(cloud).despawn();
        }
    }
}

/// One breath of plume `id` at `at`: the dose, already taken out of the air
/// and out of `payload`, or `None` if there is too little there to matter.
fn breathe(
    air: &mut air_sim::Air,
    id: air_sim::PlumeId,
    at: Vec3,
    ratio: f32,
    tuning: &crate::air::SmokeTuning,
    payload: &mut Solution,
) -> Option<Solution> {
    let at = at.to_array();
    let wanted = air.concentration(id, at) * tuning.breath;
    if wanted * ratio < tuning.min_dose {
        return None;
    }
    let taken = air.take(id, at, wanted);
    let dose = payload.split(Units::from_f64((taken * ratio) as f64));
    (!dose.is_empty()).then_some(dose)
}

/// Marks the sphere drawn for an [`ActiveHazard`].
///
/// Excluded from the interaction raycast for exactly the reason `SmokeVisual`
/// is: the rad leak is a 4.5m sphere centred on the ChemMaster 5000, so without this
/// an incident would make the ChemMaster 5000 — and half the hall behind it —
/// unusable for the whole forty seconds it runs.
#[derive(Component)]
pub struct HazardVisual;

/// Builds the sphere for a scripted incident, locally on each client.
///
/// The counterpart to the smoke volume (`air::volume`), and missing until now: an
/// `ActiveHazard` was spawned with a `Transform` and a `Visibility` but no mesh
/// at all, so the radiation leak and the coolant vent were unmarked volumes.
/// The player got a radio warning naming a rough location in prose and then a
/// green screen flash once they were already standing in it — the intended
/// counterplay, "walk out of it", had nothing to walk out of.
///
/// Runs on every peer with no authority gate, keyed on `Added<ActiveHazard>`:
/// replication carries the data, each end builds its own meshes and materials.
fn build_hazard_visuals(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    new_hazards: Query<(Entity, &ActiveHazard), Added<ActiveHazard>>,
) {
    for (entity, hazard) in &new_hazards {
        let (r, g, b) = hazard.color;
        let material = materials.add(StandardMaterial {
            base_color: Color::srgba(r, g, b, 0.16),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            // Visible from inside as well as outside. Backface culling would
            // make the boundary vanish the moment you stepped through it,
            // which is precisely when you most need to see where it is.
            cull_mode: None,
            double_sided: true,
            ..default()
        });
        commands.spawn((
            Mesh3d(meshes.add(Sphere::new(hazard.radius))),
            MeshMaterial3d(material),
            Transform::default(),
            HazardVisual,
            ChildOf(entity),
        ));
    }
}

#[cfg(test)]
mod tests {
    //! Headless: an effect goes in, something happens in the room.

    use super::*;
    use crate::containers::ContainerKind;
    use crate::player::Chemist;
    use chem_sim::ChemData;
    use std::collections::HashSet;
    use std::time::Duration;

    fn test_app() -> App {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should load");

        let mut app = App::new();
        app.insert_resource(ChemDb(data))
            .init_resource::<RadioLog>()
            .init_resource::<MetabolismClock>()
            .init_resource::<Time>()
            .add_message::<ReactionsFired>()
            .add_message::<ChemicalExposure>()
            .add_message::<ChemicalImpulse>()
            .add_message::<ElectricalPulse>()
            .add_message::<ReactionImpact>()
            .add_message::<ToClients<HazardFelt>>()
            .add_systems(
                Update,
                (
                    spawn_hazards,
                    apply_electrical_pulses,
                    apply_chemical_impulses,
                    crate::air::track_plumes,
                    expose_to_smoke,
                )
                    .chain(),
            );
        crate::air::open_floor(&mut app);
        app
    }

    /// A beaker sitting on a bench at `position`, holding `contents`.
    #[test]
    fn sb14_internal_explosion_keeps_patient_and_applies_point_blank_damage_once() {
        let mut app = test_app();
        app.add_systems(
            Update,
            crate::body::forward_body_reactions.before(spawn_hazards),
        );
        let victim = chemist_at(&mut app, Vec3::ZERO);
        let bystander = crew_at(&mut app, Vec3::X);
        let db = app.world().resource::<ChemDb>().0.clone();
        let mut blood = chem_sim::Bloodstream::default();
        let mut vitals = chem_sim::Vitals::default();
        let mut dose = Solution::unbounded();
        let _ = dose.add(db.reagent("potassium"), Units::whole(6));
        let _ = dose.add(db.reagent("water"), Units::whole(6));
        blood.receive(&mut dose, Route::Injected, &mut vitals, &db);
        app.world_mut()
            .entity_mut(victim)
            .insert((Bloodstream(blood), Body(vitals)));
        app.update();
        let expected = explosion_damage(12.0, 0.0);
        assert_eq!(app.world().get::<Body>(victim).unwrap().0.damage, expected);
        assert!(app.world().get::<Body>(victim).unwrap().0.collapsed);
        assert_eq!(
            app.world().get::<Body>(bystander).unwrap().0.damage,
            explosion_damage(12.0, 1.0)
        );
        app.update();
        assert_eq!(app.world().get::<Body>(victim).unwrap().0.damage, expected);
    }

    #[test]
    fn sb15_puddle_smoke_moves_payload_without_duplication() {
        let mut app = test_app();
        let water = app.world().resource::<ChemDb>().reagent("water");
        let mut s = Solution::unbounded();
        let _ = s.add(water, Units::whole(20));
        let puddle = app
            .world_mut()
            .spawn((
                crate::chem_world::ChemicalPuddle::from_solution(s, None),
                Transform::default(),
            ))
            .id();
        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: Vec::new(),
            source: Some(ReactionOrigin {
                kind: ReactionSource::Puddle,
                position: Vec3::ZERO,
                owner: None,
            }),
            container: puddle,
            effects: vec![ReactionEffect::Smoke(2.0)],
            reactions: Vec::new(),
            distinct_reagents: 1,
        });
        app.update();
        let left = app
            .world()
            .get::<crate::chem_world::ChemicalPuddle>(puddle)
            .unwrap()
            .solution
            .total_volume();
        let carried: Units = app
            .world_mut()
            .query::<&SmokePayload>()
            .iter(app.world())
            .map(|s| s.0.total_volume())
            .sum();
        assert_eq!(left, Units::whole(15), "a quarter of the puddle vents");
        assert_eq!(left + carried, Units::whole(20));
    }

    /// A beaker sitting on a bench at `position`, holding `contents`.
    fn beaker_at(app: &mut App, position: Vec3, contents: &[(&str, i32)]) -> Entity {
        let db = app.world().resource::<ChemDb>().0.clone();
        let mut container = Container::new(ContainerKind::LargeBeaker);
        for (key, amount) in contents {
            let overflow = container
                .solution
                .add(db.reagent(key), Units::whole(*amount));
            assert!(overflow.is_zero(), "{key} overflowed the test beaker");
        }
        app.world_mut()
            .spawn((container, Transform::from_translation(position)))
            .id()
    }

    fn chemist_at(app: &mut App, position: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Bloodstream::default(),
                Transform::from_translation(position),
            ))
            .id()
    }

    /// A crew member with a body, standing at `position` — M12's proof that
    /// hazards no longer only ever touch the chemist.
    fn crew_at(app: &mut App, position: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: "Bystander".to_string(),
                    role: "Service".to_string(),
                },
                Body::default(),
                Bloodstream::default(),
                Transform::from_translation(position),
            ))
            .id()
    }

    fn report(app: &mut App, container: Entity, effects: Vec<ReactionEffect>) {
        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: Vec::new(),
            source: None,
            reactions: Vec::new(),
            container,
            effects,
            distinct_reagents: 0,
        });
        app.update();
    }

    #[test]
    fn an_open_bench_blast_empties_the_fixed_vessel_without_removing_it() {
        let mut app = test_app();
        let bench = app.world_mut().spawn_empty().id();
        let fixed = beaker_at(&mut app, Vec3::ZERO, &[("water", 10)]);
        app.world_mut()
            .entity_mut(fixed)
            .insert(crate::bench::InBench {
                bench,
                socket: crate::bench::BenchSocket::Reaction,
            });
        report(&mut app, fixed, vec![ReactionEffect::Explosion(2.0)]);
        assert!(app
            .world()
            .get::<Container>(fixed)
            .unwrap()
            .solution
            .is_empty());
        assert!(app.world().get::<crate::bench::InBench>(fixed).is_some());
    }

    fn clouds(app: &mut App) -> usize {
        app.world_mut()
            .query::<&SmokeCloud>()
            .iter(app.world())
            .count()
    }

    /// Runs one metabolism beat, which is when smoke exposure lands.
    fn one_tick(app: &mut App) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(2.0));
        app.world_mut()
            .resource_mut::<MetabolismClock>()
            .0
            .tick(Duration::from_secs_f32(2.0));
        app.update();
    }

    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    #[test]
    fn a_smoke_effect_hangs_a_cloud_where_the_beaker_was() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::new(2.0, 1.0, -1.0), &[("radium", 40)]);

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);

        assert_eq!(clouds(&mut app), 1);
        let mut query = app.world_mut().query::<(&SmokeCloud, &Transform)>();
        let (cloud, transform) = query.iter(app.world()).next().unwrap();
        assert_eq!(cloud.footprint, 2.5);
        assert_eq!(cloud.kind, SmokeKind::Reaction);
        assert_eq!(transform.translation, Vec3::new(2.0, 1.0, -1.0));
    }

    #[test]
    fn machine_smoke_is_located_at_and_attributed_to_its_operator() {
        let mut app = test_app();
        let operator = app.world_mut().spawn_empty().id();
        let machine = app
            .world_mut()
            .spawn((
                Machine {
                    kind: crate::machines::MachineKind::Packager,
                    in_use_by: Some(operator),
                    access: default(),
                    disabled_for: 0.0,
                },
                Transform::from_xyz(4.0, 0.8, -2.0),
            ))
            .id();
        let beaker = beaker_at(&mut app, Vec3::new(50.0, 0.0, 50.0), &[("radium", 40)]);
        app.world_mut().entity_mut(beaker).insert(InSlot(machine));
        let bystander = crew_at(&mut app, Vec3::new(4.0, 0.8, -2.0));

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);

        let mut query = app.world_mut().query::<(&SmokeOwner, &Transform)>();
        let (owner, transform) = query.iter(app.world()).next().unwrap();
        assert_eq!(owner.0, Some(operator));
        assert_eq!(transform.translation, Vec3::new(4.0, 0.8, -2.0));

        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);
        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .filter(|record| record.target == bystander)
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, Some(operator));
        assert_eq!(records[0].source, ExposureSource::Smoke);
        assert_eq!(records[0].route, Route::Inhaled);
    }

    #[test]
    fn a_cloud_costs_the_batch_it_came_from() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.0)]);

        let left = app.world().get::<Container>(beaker).unwrap();
        assert_eq!(
            left.solution.total_volume(),
            Units::whole(30),
            "smoke that costs nothing is a light show"
        );
    }

    #[test]
    fn duplicate_effects_from_one_resolve_make_a_single_cloud() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);

        // A chain firing the same smoking reaction twice in one resolve.
        report(
            &mut app,
            beaker,
            vec![ReactionEffect::Smoke(1.0), ReactionEffect::Smoke(3.0)],
        );

        assert_eq!(clouds(&mut app), 1, "one resolve, one cloud");
        let mut query = app.world_mut().query::<&SmokeCloud>();
        assert_eq!(
            query.iter(app.world()).next().unwrap().footprint,
            3.0,
            "at the widest radius reported"
        );
    }

    #[test]
    fn a_cloud_doses_whoever_is_standing_in_it_and_nobody_else() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("plasma", 40)]);
        let inside = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));
        let outside = chemist_at(&mut app, Vec3::new(6.0, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);
        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);

        let plasma = app.world().resource::<ChemDb>().reagent("plasma");
        assert!(
            app.world()
                .get::<Bloodstream>(inside)
                .unwrap()
                .0
                .blood
                .volume_of(plasma)
                .is_positive(),
            "standing in it should get you a dose"
        );
        assert!(
            app.world()
                .get::<Bloodstream>(outside)
                .unwrap()
                .0
                .is_empty(),
            "and standing clear of it should not"
        );
    }

    #[test]
    fn a_cloud_doses_a_bystander_crew_member_too() {
        // M12: crew are no longer structurally immune to a chemist's own
        // chemistry — they lack `Chemist`, not `Body`, so the crew-side
        // query in `expose_to_smoke` has to catch them independently.
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("plasma", 40)]);
        let bystander = crew_at(&mut app, Vec3::new(1.0, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);
        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);

        let plasma = app.world().resource::<ChemDb>().reagent("plasma");
        assert!(
            app.world()
                .get::<Bloodstream>(bystander)
                .unwrap()
                .0
                .blood
                .volume_of(plasma)
                .is_positive(),
            "a crew member standing in the cloud should be dosed exactly like a chemist"
        );
    }

    #[test]
    fn an_equipment_leak_hurts_but_is_nobodys_assault() {
        let mut app = test_app();
        let bystander = crew_at(&mut app, Vec3::new(0.5, 0.0, 0.0));
        let ammonia = app.world().resource::<ChemDb>().reagent("ammonia");
        let mut payload = Solution::unbounded();
        let _ = payload.add(ammonia, Units::whole(20));
        let mut commands = app.world_mut().commands();
        let cloud = spawn_smoke(
            &mut commands,
            SmokeKind::Duct,
            0.75,
            payload,
            None,
            Vec3::ZERO,
        )
        .unwrap();
        commands.entity(cloud).insert(Accidental);
        app.world_mut().flush();
        app.update();
        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);

        let records: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .filter(|record| record.target == bystander)
            .collect();
        assert!(!records.is_empty(), "the leak reaches them");
        assert!(records.iter().all(|r| r.harmful && r.authorized));
    }

    #[test]
    fn trace_smoke_writes_no_exposure_records() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("plasma", 2)]);
        let chemist = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);
        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);

        let records = app
            .world_mut()
            .resource_mut::<Messages<ChemicalExposure>>()
            .drain()
            .count();
        assert_eq!(records, 0, "half a unit spread over a room is not a dose");
        assert!(app
            .world()
            .get::<Bloodstream>(chemist)
            .unwrap()
            .0
            .is_empty());
    }

    #[test]
    fn the_dose_is_strongest_nearest_the_source() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("plasma", 80)]);
        let near = chemist_at(&mut app, Vec3::new(0.5, 0.0, 0.0));
        let farther = chemist_at(&mut app, Vec3::new(2.5, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.5)]);
        crate::air::run_for(app.world_mut(), 3.0);
        one_tick(&mut app);

        let plasma = app.world().resource::<ChemDb>().reagent("plasma");
        let blood = |who| {
            app.world()
                .get::<Bloodstream>(who)
                .unwrap()
                .0
                .blood
                .volume_of(plasma)
        };
        assert!(
            blood(near) > blood(farther),
            "{:?} vs {:?}",
            blood(near),
            blood(farther)
        );
        assert!(blood(farther).is_positive());
    }

    #[test]
    fn an_obscurant_hides_you_but_never_doses() {
        let mut app = test_app();
        let chemist = chemist_at(&mut app, Vec3::new(0.5, 0.0, 0.0));
        app.world_mut().spawn((
            SmokeCloud {
                kind: SmokeKind::Obscurant,
                footprint: 2.4,
            },
            SmokePayload(Solution::unbounded()),
            SmokeOwner(None),
            Transform::default(),
        ));
        app.update();
        crate::air::run_for(app.world_mut(), 2.0);
        one_tick(&mut app);

        assert_eq!(clouds(&mut app), 1, "it is still hanging there");
        assert!(app
            .world()
            .get::<Bloodstream>(chemist)
            .unwrap()
            .0
            .is_empty());
        let cloud = app
            .world_mut()
            .query_filtered::<Entity, With<SmokeCloud>>()
            .single(app.world())
            .unwrap();
        let sim = app.world().resource::<crate::air::AirSim>();
        let id = sim.plume_of(cloud).unwrap();
        assert!(sim.air.concentration(id, [0.5, 1.0, 0.0]) > 0.5);
    }

    #[test]
    fn a_cloud_clears() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);
        report(&mut app, beaker, vec![ReactionEffect::Smoke(2.0)]);
        assert_eq!(clouds(&mut app), 1);

        // It spreads out and normal air dilutes it until there is nothing
        // left worth keeping.
        crate::air::run_for(app.world_mut(), 600.0);
        one_tick(&mut app);

        assert_eq!(clouds(&mut app), 0, "smoke clears");
    }

    #[test]
    fn chamber_smoke_conserves_payload_and_identifies_operator() {
        let mut app = test_app();
        let player = chemist_at(&mut app, Vec3::splat(30.0));
        let reagent = app.world().resource::<ChemDb>().reagent("radium");
        let mut mixture = Solution::unbounded();
        let _ = mixture.add(reagent, Units::whole(40));
        let mut station = Machine::new(crate::machines::MachineKind::Packager);
        station.in_use_by = Some(player);
        let machine = app
            .world_mut()
            .spawn((
                station,
                crate::machines::Buffer(mixture),
                Transform::from_xyz(4.0, 0.0, 4.0),
            ))
            .id();
        report(&mut app, machine, vec![ReactionEffect::Smoke(2.0)]);
        let (payload, owner, transform) = app
            .world_mut()
            .query::<(&SmokePayload, &SmokeOwner, &Transform)>()
            .single(app.world())
            .unwrap();
        assert_eq!(
            payload.0.total_volume(),
            Units::whole(10),
            "a quarter of the batch"
        );
        assert_eq!(owner.0, Some(player));
        assert_eq!(transform.translation, Vec3::new(4.0, 0.0, 4.0));
        assert_eq!(
            app.world()
                .get::<crate::machines::Buffer>(machine)
                .unwrap()
                .0
                .total_volume(),
            Units::whole(30)
        );
    }

    #[test]
    fn chamber_explosion_consumes_batch_without_destroying_equipment() {
        let mut app = test_app();
        let player = chemist_at(&mut app, Vec3::new(0.5, 0.0, 0.0));
        let reagent = app.world().resource::<ChemDb>().reagent("radium");
        let mut mixture = Solution::unbounded();
        let _ = mixture.add(reagent, Units::whole(40));
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(crate::machines::MachineKind::Packager),
                crate::machines::Buffer(mixture),
                Transform::default(),
            ))
            .id();
        report(&mut app, machine, vec![ReactionEffect::Explosion(3.0)]);
        assert!(app.world().get::<Machine>(machine).is_some());
        assert!(app
            .world()
            .get::<crate::machines::Buffer>(machine)
            .unwrap()
            .0
            .is_empty());
        assert!(app
            .world()
            .get::<Body>(player)
            .unwrap()
            .0
            .total()
            .is_positive());
    }

    #[test]
    fn an_explosion_takes_the_glassware_and_hurts_by_distance() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);
        let near = chemist_at(&mut app, Vec3::new(0.5, 0.0, 0.0));
        let far = chemist_at(&mut app, Vec3::new(3.0, 0.0, 0.0));
        let clear = chemist_at(&mut app, Vec3::new(20.0, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Explosion(3.0)]);

        assert!(
            app.world().get_entity(beaker).is_err(),
            "the glass and everything in it are gone"
        );

        let hurt = |entity: Entity| app.world().get::<Body>(entity).unwrap().0.total();
        assert!(hurt(near) > hurt(far), "closer should hurt more");
        assert!(hurt(far).is_positive());
        assert_eq!(hurt(clear), Units::ZERO, "and the blast has a limit");
    }

    #[test]
    fn a_service_room_blast_keeps_npc_and_player_roots_on_their_floor() {
        let mut app = test_app();
        let areas = crate::lab::tb_map::authored_walkable_areas();
        // The authored Service cleanup point, beside the room in the report.
        let at = Vec3::new(-31.5, 0.0, 33.0);
        assert_eq!(areas.room_at(at), Some("Service"));
        app.insert_resource(areas);
        for (center, half_extents) in crate::lab::tb_map::authored_solid_colliders() {
            app.world_mut()
                .spawn((Transform::from_translation(center), Solid { half_extents }));
        }
        let beaker = beaker_at(&mut app, at + Vec3::Y * 0.93, &[("oil", 1)]);
        let crew = crew_at(&mut app, at + Vec3::new(0.0, crate::crew::BODY_OFFSET, 1.0));
        let player = chemist_at(
            &mut app,
            at + Vec3::new(0.0, crate::player::EYE_HEIGHT, -1.0),
        );
        let before = app.world().get::<Transform>(crew).unwrap().translation;

        report(&mut app, beaker, vec![ReactionEffect::Explosion(3.0)]);
        app.update();
        assert!(
            app.world()
                .get::<Transform>(crew)
                .unwrap()
                .translation
                .distance(before)
                > 0.1
        );
        for (entity, height) in [
            (crew, crate::crew::BODY_OFFSET),
            (player, crate::player::EYE_HEIGHT),
        ] {
            assert!(app
                .world()
                .get::<Bloodstream>(entity)
                .unwrap()
                .0
                .knocked_down());
            assert!(
                (app.world().get::<Transform>(entity).unwrap().translation.y - height).abs()
                    < 0.001,
                "blast must preserve the owner's standing height"
            );
            app.world_mut()
                .get_mut::<Bloodstream>(entity)
                .unwrap()
                .0
                .counter_status(chem_sim::StatusKind::KnockedDown, 10.0, 10.0);
        }
        app.update();
        assert!(
            (app.world().get::<Transform>(crew).unwrap().translation.y - crate::crew::BODY_OFFSET)
                .abs()
                < 0.001,
            "recovery must not leave the NPC standing 77 cm above the floor"
        );
    }

    #[test]
    fn chemical_pushes_preserve_each_body_height_on_a_raised_deck() {
        let mut app = test_app();
        let mut areas = WalkableAreas::default();
        areas.push_surface(
            crate::lab::Bounds {
                min_x: -10.0,
                max_x: 10.0,
                min_z: -10.0,
                max_z: 10.0,
            },
            None,
            None,
            crate::lab::FloorProfile::Flat(4.0),
        );
        app.insert_resource(areas);
        let source = beaker_at(&mut app, Vec3::new(0.0, 4.93, 0.0), &[("radium", 1)]);
        let crew = crew_at(
            &mut app,
            Vec3::new(1.0, 4.0 + crate::crew::BODY_OFFSET, 0.0),
        );
        let player = chemist_at(
            &mut app,
            Vec3::new(-1.0, 4.0 + crate::player::EYE_HEIGHT, 0.0),
        );
        report(
            &mut app,
            source,
            vec![ReactionEffect::Pulse {
                kind: PulseKind::Push,
                power: 4.0,
            }],
        );
        app.update();
        for (entity, height) in [
            (crew, crate::crew::BODY_OFFSET),
            (player, crate::player::EYE_HEIGHT),
        ] {
            let at = app.world().get::<Transform>(entity).unwrap().translation;
            assert!(at.x.abs() > 1.1, "pulse must actually shove the body");
            assert!(
                (at.y - 4.0 - height).abs() < 0.001,
                "pulse must preserve deck and body offset: {at}"
            );
        }
    }

    #[test]
    fn a_blast_throws_people_floors_the_closest_and_flings_its_contents() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("oil", 40)]);
        let near = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));
        let clear = chemist_at(&mut app, Vec3::new(20.0, 0.0, 0.0));

        report(&mut app, beaker, vec![ReactionEffect::Explosion(3.0)]);
        app.update();

        let at = |entity| app.world().get::<Transform>(entity).unwrap().translation;
        assert!(
            at(near).x > 1.5,
            "thrown away from the blast, to {}",
            at(near)
        );
        assert!(app
            .world()
            .get::<Bloodstream>(near)
            .unwrap()
            .0
            .knocked_down());
        assert_eq!(at(clear), Vec3::new(20.0, 0.0, 0.0));
        assert!(!app
            .world()
            .get::<Bloodstream>(clear)
            .unwrap()
            .0
            .knocked_down());

        let oil = app.world().resource::<ChemDb>().reagent("oil");
        let splats: Vec<_> = app
            .world_mut()
            .query::<&crate::chem_world::ChemicalPuddle>()
            .iter(app.world())
            .map(|spill| spill.solution.volume_of(oil))
            .collect();
        assert!(splats.len() >= 2, "flung out as several spills");
        assert_eq!(
            splats.iter().copied().sum::<Units>(),
            Units::whole(40),
            "none of it vanishes"
        );
    }

    #[test]
    fn a_blast_in_an_empty_room_does_not_panic() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);

        report(&mut app, beaker, vec![ReactionEffect::Explosion(3.0)]);

        assert!(app.world().get_entity(beaker).is_err());
    }

    #[test]
    fn a_beaker_that_goes_off_in_your_hand_finds_your_hand() {
        // A held container's own transform is meaningless on the server, so the
        // blast has to locate the holder. Without this the bang lands at the
        // world origin and the person holding it walks away unhurt.
        let mut app = test_app();
        let chemist = chemist_at(&mut app, Vec3::new(4.0, 0.0, 4.0));
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);
        app.world_mut().entity_mut(beaker).insert(HeldBy(chemist));

        report(&mut app, beaker, vec![ReactionEffect::Explosion(3.0)]);

        assert!(
            app.world()
                .get::<Body>(chemist)
                .unwrap()
                .0
                .total()
                .is_positive(),
            "it went off in their hand; they should be hurt"
        );
    }

    #[test]
    fn push_and_pull_pulses_move_chemists_and_crew_in_opposite_directions() {
        let mut app = test_app();
        let push_beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 1)]);
        let chemist = chemist_at(&mut app, Vec3::new(2.0, 0.0, 0.0));
        let crew = crew_at(&mut app, Vec3::new(-2.0, 0.0, 0.0));

        report(
            &mut app,
            push_beaker,
            vec![ReactionEffect::Pulse {
                kind: PulseKind::Push,
                power: 4.0,
            }],
        );

        assert!(
            app.world().get::<Transform>(chemist).unwrap().translation.x > 2.0,
            "a chemist should be thrown away from the reaction"
        );
        assert!(
            app.world().get::<Transform>(crew).unwrap().translation.x < -2.0,
            "crew use the same physical pulse rules"
        );
        assert!(
            app.world().get_entity(push_beaker).is_ok(),
            "a pressure pulse is not an explosion and leaves its container"
        );

        let pull_beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 1)]);
        let before = app.world().get::<Transform>(chemist).unwrap().translation.x;
        report(
            &mut app,
            pull_beaker,
            vec![ReactionEffect::Pulse {
                kind: PulseKind::Pull,
                power: 4.0,
            }],
        );
        assert!(
            app.world().get::<Transform>(chemist).unwrap().translation.x < before,
            "an attraction pulse should draw the same chemist back inward"
        );
    }

    #[test]
    fn concussive_pulses_disorient_bodies_without_moving_them() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 1)]);
        let chemist = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));
        let original = app.world().get::<Transform>(chemist).unwrap().translation;

        report(
            &mut app,
            beaker,
            vec![ReactionEffect::Pulse {
                kind: PulseKind::Concuss,
                power: 4.0,
            }],
        );

        let blood = app.world().get::<Bloodstream>(chemist).unwrap();
        assert!(
            blood.0.status(chem_sim::StatusKind::Muted).intensity > 0.0,
            "sonic pressure should produce a readable deafening analogue"
        );
        assert!(
            blood.0.status(chem_sim::StatusKind::Unsteady).intensity > 0.0,
            "the same pulse should visibly disrupt coordination"
        );
        assert_eq!(
            app.world().get::<Transform>(chemist).unwrap().translation,
            original,
            "concussion is distinct from Sorium and Liquid Dark Matter force"
        );
    }

    #[test]
    fn chemical_force_respects_solids_and_never_moves_machinery() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 1)]);
        let chemist = chemist_at(&mut app, Vec3::new(2.0, 0.0, 0.0));
        app.world_mut().spawn((
            Transform::from_xyz(3.0, 0.0, 0.0),
            Solid {
                half_extents: Vec3::new(0.2, 2.0, 2.0),
            },
        ));
        let machine = app
            .world_mut()
            .spawn((
                Machine {
                    kind: crate::machines::MachineKind::Packager,
                    in_use_by: None,
                    access: default(),
                    disabled_for: 0.0,
                },
                Transform::from_xyz(1.0, 0.0, 1.0),
            ))
            .id();

        report(
            &mut app,
            beaker,
            vec![ReactionEffect::Pulse {
                kind: PulseKind::Push,
                power: 9.0,
            }],
        );

        assert!(
            app.world().get::<Transform>(chemist).unwrap().translation.x <= 2.45,
            "forced movement must stop at the wall's player-radius envelope"
        );
        assert_eq!(
            app.world().get::<Transform>(machine).unwrap().translation,
            Vec3::new(1.0, 0.0, 1.0),
            "core lab machinery is not a movable body"
        );
    }

    #[test]
    fn emp_disables_nearby_machinery_and_fails_airlocks_open() {
        let mut app = test_app();
        let source = beaker_at(&mut app, Vec3::ZERO, &[("iron", 1)]);
        let owner = app.world_mut().spawn_empty().id();
        let near_machine = app
            .world_mut()
            .spawn((
                Machine {
                    kind: crate::machines::MachineKind::Packager,
                    in_use_by: Some(owner),
                    access: default(),
                    disabled_for: 0.0,
                },
                Transform::from_xyz(1.0, 0.0, 0.0),
            ))
            .id();
        let far_machine = app
            .world_mut()
            .spawn((
                Machine::new(crate::machines::MachineKind::Grinder),
                Transform::from_xyz(20.0, 0.0, 0.0),
            ))
            .id();
        let door = app
            .world_mut()
            .spawn((
                crate::door::Door {
                    open: false,
                    bridge_id: "emp-test".to_string(),
                    along_x: true,
                    skin: crate::door::DoorSkin::Chemistry,
                    disabled_for: 0.0,
                },
                Transform::from_xyz(2.0, 0.0, 0.0),
            ))
            .id();

        report(&mut app, source, vec![ReactionEffect::Emp(4.0)]);

        let machine = app.world().get::<Machine>(near_machine).unwrap();
        assert!(machine.disabled_for >= 8.0);
        assert_eq!(machine.in_use_by, None, "the outage releases its operator");
        assert_eq!(
            app.world()
                .get::<Machine>(far_machine)
                .unwrap()
                .disabled_for,
            0.0,
            "equipment outside the pulse remains usable"
        );
        let door = app.world().get::<crate::door::Door>(door).unwrap();
        assert!(door.open);
        assert!(door.disabled_for >= 8.0);
    }

    #[test]
    fn tesla_arcs_burn_and_disorient_bodies_while_disrupting_equipment() {
        let mut app = test_app();
        let source = beaker_at(&mut app, Vec3::ZERO, &[("teslium", 1)]);
        let chemist = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));
        let crew = crew_at(&mut app, Vec3::new(-1.0, 0.0, 0.0));
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(crate::machines::MachineKind::Packager),
                Transform::from_xyz(1.5, 0.0, 0.0),
            ))
            .id();

        report(&mut app, source, vec![ReactionEffect::Electric(4.0)]);

        for body_entity in [chemist, crew] {
            assert!(
                app.world()
                    .get::<Body>(body_entity)
                    .unwrap()
                    .0
                    .total()
                    .is_positive(),
                "every nearby body shares the electrical damage rules"
            );
            assert!(
                app.world()
                    .get::<Bloodstream>(body_entity)
                    .unwrap()
                    .0
                    .status(chem_sim::StatusKind::Unsteady)
                    .intensity
                    > 0.0,
                "the shock has a readable motor impairment"
            );
        }
        assert!(app.world().get::<Machine>(machine).unwrap().disabled_for > 0.0);
    }

    // -----------------------------------------------------------------------
    // Scripted incidents
    // -----------------------------------------------------------------------

    #[test]
    fn the_hazard_script_parses_and_is_sane() {
        // The asset loader would only complain about this at startup, and only
        // by panicking a player's game rather than a test.
        let script: HazardScript =
            ron::from_str(include_str!("../../assets/data/station.hazards.ron"))
                .expect("station.hazards.ron should parse");

        assert!(!script.incidents.is_empty());
        assert!(
            script.warning_seconds > 0.0,
            "a hazard with no warning is a gotcha"
        );
        assert!(script.gap_seconds.0 <= script.gap_seconds.1);
        let mut spots = HashSet::new();
        for incident in &script.incidents {
            assert!(!incident.spot.trim().is_empty());
            assert!(
                spots.insert(incident.spot.as_str()),
                "'{}' is reused; incidents need independently authored locations",
                incident.spot
            );
            assert!(incident.radius > 0.0, "'{}' reaches nobody", incident.id);
            assert!(incident.duration > 0.0, "'{}' never happens", incident.id);
            assert!(incident.intensity > 0.0, "'{}' does nothing", incident.id);
            assert!(
                !incident.warning.is_empty() && !incident.onset.is_empty(),
                "'{}' needs both lines: one to react to and one to confirm it",
                incident.id
            );
        }
    }

    fn scheduled_incident_app(spots: CrisisSpots) -> App {
        let script: HazardScript =
            ron::from_str(include_str!("../../assets/data/station.hazards.ron")).unwrap();
        let pending_def = script.incidents[0].clone();
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default())
            .init_asset::<HazardScript>();
        let handle = app
            .world_mut()
            .resource_mut::<Assets<HazardScript>>()
            .add(script);
        app.insert_resource(PendingHazardScript(handle))
            .insert_resource(IncidentSchedule {
                next_in: Some(0.0),
                warning_in: Some(0.0),
                pending: Some(pending_def),
            })
            .insert_resource(spots)
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .add_systems(Update, schedule_incidents);
        app
    }

    #[test]
    fn a_scripted_incident_uses_its_authored_map_transform() {
        let expected =
            Transform::from_xyz(17.0, 2.0, -8.0).with_rotation(Quat::from_rotation_y(0.7));
        let mut spots = CrisisSpots::default();
        spots.insert("hazard.rad_leak", expected);
        let mut app = scheduled_incident_app(spots);

        advance(&mut app, 0.1);

        let mut hazards = app.world_mut().query::<(&ActiveHazard, &Transform)>();
        let (_, actual) = hazards
            .iter(app.world())
            .next()
            .expect("the pending incident should start");
        assert_eq!(*actual, expected);
    }

    #[test]
    fn only_a_radiological_incident_arms_the_klaxon() {
        // Both authored incidents dose whoever stands in one — that is not the
        // question the flag answers. The alarm belongs to the leak, and a
        // coolant line weeping in the reaction bay sounding a rad klaxon would
        // teach the player to stop trusting it.
        let script: HazardScript =
            ron::from_str(include_str!("../../assets/data/station.hazards.ron")).unwrap();
        let radiological: Vec<&str> = script
            .incidents
            .iter()
            .filter(|incident| incident.radiological)
            .map(|incident| incident.id.as_str())
            .collect();
        assert_eq!(radiological, ["rad_leak"]);

        // And the flag has to survive onto the spawned entity, which is the
        // only thing a client ever sees — `scheduled_incident_app` primes the
        // first authored incident, the leak.
        let mut spots = CrisisSpots::default();
        spots.insert("hazard.rad_leak", Transform::default());
        let mut app = scheduled_incident_app(spots);

        advance(&mut app, 0.1);

        let mut hazards = app.world_mut().query::<&ActiveHazard>();
        let hazard = hazards
            .iter(app.world())
            .next()
            .expect("the pending incident should start");
        assert!(hazard.radiological);
    }

    #[test]
    fn a_scripted_incident_with_a_missing_spot_is_skipped() {
        let mut app = scheduled_incident_app(CrisisSpots::default());

        advance(&mut app, 0.1);

        assert_eq!(
            app.world_mut()
                .query::<&ActiveHazard>()
                .iter(app.world())
                .count(),
            0
        );
        let schedule = app.world().resource::<IncidentSchedule>();
        assert!(schedule.pending.is_none());
        assert!(
            schedule.next_in.is_some(),
            "a skipped event should reschedule"
        );
    }

    #[test]
    fn an_incident_irradiates_whoever_is_inside_it() {
        let mut app = test_app();
        app.add_systems(Update, run_incidents);
        let inside = chemist_at(&mut app, Vec3::new(1.0, 0.0, 0.0));
        let outside = chemist_at(&mut app, Vec3::new(9.0, 0.0, 0.0));
        app.world_mut().spawn((
            ActiveHazard {
                radius: 4.5,
                remaining: 40.0,
                intensity: 2.0,
                color: default_hazard_color(),
                radiological: true,
            },
            Transform::default(),
        ));

        one_tick(&mut app);

        let irradiation = |entity: Entity| {
            app.world()
                .get::<Bloodstream>(entity)
                .unwrap()
                .0
                .status(chem_sim::StatusKind::Irradiated)
        };
        assert!(irradiation(inside).remaining > 0.0);
        assert_eq!(irradiation(inside).intensity, 2.0);
        assert_eq!(
            irradiation(outside).remaining,
            0.0,
            "walking out of it is a real answer"
        );
    }

    #[test]
    fn an_incident_expires() {
        let mut app = test_app();
        app.add_systems(Update, run_incidents);
        app.world_mut().spawn((
            ActiveHazard {
                radius: 4.5,
                remaining: 2.0,
                intensity: 2.0,
                color: default_hazard_color(),
                radiological: true,
            },
            Transform::default(),
        ));

        for _ in 0..8 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(0.5));
            app.update();
        }

        let mut query = app.world_mut().query::<&ActiveHazard>();
        assert_eq!(query.iter(app.world()).count(), 0);
    }

    #[test]
    fn an_incident_gets_a_sphere_the_player_can_actually_see() {
        // The zone used to be spawned with a `Transform` and a `Visibility` and
        // no mesh at all, which made the intended counterplay — "walk out of
        // it" — impossible to aim: you learned where the edge was by the screen
        // going green. Keyed on `Added`, unauthored by the authority, so a
        // joining client builds its own from the replicated component.
        let mut app = test_app();
        app.add_plugins(AssetPlugin::default())
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .add_systems(Update, build_hazard_visuals);

        let hazard = app
            .world_mut()
            .spawn((
                ActiveHazard {
                    radius: 4.5,
                    remaining: 40.0,
                    intensity: 2.0,
                    color: (0.45, 0.95, 0.35),
                    radiological: true,
                },
                Transform::default(),
            ))
            .id();

        app.update();

        let mut visuals = app.world_mut().query::<(&HazardVisual, &ChildOf)>();
        let parents: Vec<Entity> = visuals
            .iter(app.world())
            .map(|(_, parent)| parent.parent())
            .collect();
        assert_eq!(
            parents,
            vec![hazard],
            "the hazard should carry exactly one visual, parented to it so it \
             despawns with the incident"
        );

        // Twice must not build it twice — `Added` is the guard.
        app.update();
        let mut visuals = app.world_mut().query::<&HazardVisual>();
        assert_eq!(visuals.iter(app.world()).count(), 1);
    }

    #[test]
    fn heat_alone_is_not_a_hazard() {
        let mut app = test_app();
        let beaker = beaker_at(&mut app, Vec3::ZERO, &[("radium", 40)]);

        report(&mut app, beaker, vec![ReactionEffect::Heat(1.5)]);

        assert_eq!(clouds(&mut app), 0);
        assert!(app.world().get_entity(beaker).is_ok());
    }
}
