//! The core: its intake, the EMPs that reach it, command access and the
//! staged purge.
//!
//! Everything poured on the core goes into its intake and joins the coolant
//! loop (iron) before it reacts. That is how upkeep requests and bargains are
//! delivered, how thermite forces the access panel, and how a chemist who
//! reads the status readout can smuggle an EMP inside it. The purge runs at
//! the console; each stage the AI answers with a countermeasure the chemists
//! must answer back with chemistry.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::Units;

use super::console::{valid_action, ConsoleWorld};
use super::*;
use crate::arc::CounterSupportApplied;
use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::containers::{item_in_hand, Container, ContainerKind, InventorySlot};
use crate::crew::CrewMember;
use crate::hazards::{ElectricalPulse, HazardFelt, HazardKind};
use crate::lab::Solid;
use crate::machines::{chemist_entity, ReactionsFired};
use crate::orders::{deliverable_amount, CounterOrder, Order, StationData};
use crate::player::Chemist;

/// Units of `key` in `dose`, purity-weighted.
fn units_of(db: &ChemDb, dose: &chem_sim::Solution, key: &str) -> f32 {
    db.reagents
        .id_of(key)
        .map(|id| dose.volume_of(id).as_f32() * dose.purity_of(id))
        .unwrap_or(0.0)
}

/// Pours held chemistry into the core's intake.
#[allow(clippy::too_many_arguments)]
pub(super) fn intake(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    world: ConsoleWorld,
    mut progress: ResMut<AiProgress>,
    mut station: ResMut<AiStation>,
    devices: Query<(&AiDevice, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    solids: Query<(Entity, &Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut fired: MessageWriter<ReactionsFired>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(db) = world.db.as_deref() else {
        requests.clear();
        return;
    };
    let script = &world.script;
    let arc_live = world
        .campaign
        .as_deref()
        .is_some_and(|campaign| running(campaign, &progress));
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok((device, at)) = devices.get(target) else {
            continue;
        };
        if device.role != DeviceRole::Core {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(item) = request
            .spray_payload
            .or_else(|| item_in_hand(player, request.hand, &inventory))
        else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        let impact = request.spray_payload.is_some();
        if kind.is_spray() && !impact {
            continue;
        }
        if (!matches!(
            kind,
            ContainerKind::Beaker
                | ContainerKind::LargeBeaker
                | ContainerKind::Bottle
                | ContainerKind::SprayBottle
        ) && !kind.is_spray())
            || (!impact
                && valid_action(
                    request.client_id,
                    target,
                    at.translation,
                    &chemists,
                    &actors,
                    &solids,
                    kind.reach(),
                )
                .is_none())
        {
            continue;
        }
        let (dose, _) = container.mutate(db, |solution| solution.split(kind.application_dose()));
        if dose.is_empty() {
            continue;
        }
        let mut lines: Vec<String> = Vec::new();
        let hostile = arc_live && progress.hostile();
        if !hostile {
            lines.push(deliver_request(
                script,
                db,
                &dose,
                &mut station,
                &mut progress,
                arc_live,
            ));
        } else {
            if let Some(line) = deliver_bargain(script, db, &dose, &mut progress, &mut station) {
                lines.push(line);
            }
            if progress.access == Access::None
                && units_of(db, &dose, &script.purge.force_reagent)
                    >= script.purge.force_units as f32
            {
                progress.access = Access::Forced;
                // It knows. Everything it still holds charges at once.
                for fixture in progress.fixtures.iter_mut().filter(|f| f.live()) {
                    if matches!(fixture.attack, AttackPhase::Cooldown { .. }) {
                        fixture.attack = AttackPhase::Cooldown { left: 0.0 };
                    }
                }
                lines.push(station.response(
                    script,
                    dialogue::Phase::Hostile,
                    dialogue::Event::ForcedAccess,
                    "The thermite burns through the core's access panel.",
                ));
            }
            if let Countermeasure::Thermal { cooled } = &mut progress.purge.counter {
                *cooled += units_of(db, &dose, &script.purge.coolant_reagent);
                if *cooled >= script.purge.coolant_units as f32 {
                    progress.purge.counter = Countermeasure::None;
                    lines.push("The core's temperature falls. The purge channel reopens.".into());
                }
            }
        }
        // Whatever went in meets the coolant loop. An EMP mix fires inside.
        let mut inside = dose.clone();
        if let Some(loop_reagent) = db.reagents.id_of(&script.intake.loop_reagent) {
            let _ = inside.add(loop_reagent, Units::whole(script.intake.loop_units as i32));
        }
        let report = chem_sim::resolve(&mut inside, &db.reactions);
        if report
            .effects
            .iter()
            .any(|effect| matches!(effect, chem_sim::ReactionEffect::Emp(_)))
        {
            if let Some(fire) = ReactionsFired::from_report(target, &report) {
                fired.write(fire);
            }
        }
        for line in lines {
            radio.push(ops_line(script, line).silent());
        }
    }
}

/// An upkeep (or odd drift) request, delivered at the intake.
fn deliver_request(
    script: &AiScript,
    db: &ChemDb,
    dose: &chem_sim::Solution,
    station: &mut AiStation,
    progress: &mut AiProgress,
    arc_live: bool,
) -> String {
    let lines = &script.lines;
    let Some(request) = station.request.as_mut() else {
        return lines.intake_idle.clone();
    };
    let got = units_of(db, dose, &request.reagent);
    if got <= 0.0 {
        return lines.intake_idle.clone();
    }
    request.delivered += got;
    let left = request.units - request.delivered;
    if left > 0.5 {
        return fill(
            &lines.request_partial,
            &[
                ("units", &format!("{}", got.round() as u32)),
                ("left", &format!("{}", left.ceil() as u32)),
            ],
        );
    }
    let odd = request.odd;
    if odd {
        station.memory.odd_filled = station.memory.odd_filled.saturating_add(1);
        // Filling an odd request feeds the turn: one more fixture when it comes.
        if arc_live && progress.phase == AiPhase::Drift {
            progress.fed = progress.fed.saturating_add(1);
        }
    } else {
        station.memory.upkeep_filled = station.memory.upkeep_filled.saturating_add(1);
        station.nudge(script.trust.request_filled);
    }
    let event = if odd {
        dialogue::Event::OddFilled
    } else {
        dialogue::Event::UpkeepFilled
    };
    station.request = None;
    let phase = if arc_live {
        dialogue::Phase::of(progress, script, station)
    } else {
        dialogue::Phase::Online
    };
    station.response(script, phase, event, &lines.request_filled)
}

/// A rogue bargain, delivered at the intake. `None` if nothing it asked for
/// went in.
fn deliver_bargain(
    script: &AiScript,
    db: &ChemDb,
    dose: &chem_sim::Solution,
    progress: &mut AiProgress,
    station: &mut AiStation,
) -> Option<String> {
    let bargain = progress.bargain.as_mut()?;
    let got = units_of(db, dose, &bargain.reagent);
    if got <= 0.0 {
        return None;
    }
    bargain.units -= got;
    if bargain.units > 0.5 {
        return Some(script.lines.bargain_pending.clone());
    }
    let bargain = progress.bargain.take()?;
    station.memory.last_bargain_kept = Some(bargain.honest);
    // It spends what it was given either way.
    progress.sync_left = (progress.sync_left - script.bargain_sync_cost).max(0.0);
    let department = format!("{:?}", bargain.department);
    // The receipt shows the price: the transfer's new share, kept or broken.
    let percent = progress.percent(script).to_string();
    let pairs = [("department", department.as_str()), ("percent", &percent)];
    if bargain.honest {
        progress
            .ceasefires
            .retain(|c| c.department != bargain.department);
        progress.ceasefires.push(Ceasefire {
            department: bargain.department,
            left: script.ceasefire_seconds,
        });
        Some(station.response(
            script,
            dialogue::Phase::Hostile,
            dialogue::Event::BargainKept,
            &fill(&script.lines.bargain_kept, &pairs),
        ))
    } else {
        Some(station.response(
            script,
            dialogue::Phase::Hostile,
            dialogue::Event::BargainBroken,
            &fill(&script.lines.bargain_broken, &pairs),
        ))
    }
}

/// An EMP within reach silences fixtures, pauses the transfer if it reaches
/// the core, and drops the purge shield.
pub(super) fn pulses(
    mut pulses: MessageReader<ElectricalPulse>,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    script: Res<Script>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
) {
    if !hostile(campaign.as_deref(), &progress) {
        pulses.clear();
        return;
    }
    for pulse in pulses.read() {
        if pulse.emp_power <= 0.0 {
            continue;
        }
        let reach = crate::hazards::electrical_radius(pulse.emp_power);
        for fixture in &mut progress.fixtures {
            if spots
                .get(&fixture.spot)
                .is_some_and(|at| at.translation.distance(pulse.origin) <= reach)
            {
                fixture.silenced = fixture.silenced.max(script.emp_silence_seconds);
                if matches!(fixture.attack, AttackPhase::Warning { .. }) {
                    fixture.attack = AttackPhase::Recovery { left: 4.0 };
                }
            }
        }
        let Some(core) = spots.get(CORE) else {
            continue;
        };
        if core.translation.distance(pulse.origin) > reach {
            continue;
        }
        progress.pulses = progress.pulses.saturating_add(1);
        progress.sync_paused = progress.sync_paused.max(script.emp_sync_pause_seconds);
        if progress.purge.counter == Countermeasure::Shield {
            progress.purge.counter = Countermeasure::None;
            radio.push(
                ops_line(
                    &script,
                    "The coupling's charge collapses. The purge channel reopens.",
                )
                .silent(),
            );
        }
    }
}

/// Runs the purge: the hold at the console, each stage's countermeasure, and
/// the heat the core vents while a thermal surge goes unanswered.
#[allow(clippy::too_many_arguments)]
pub(super) fn tick(
    time: Res<Time>,
    world: ConsoleWorld,
    mut progress: ResMut<AiProgress>,
    mut station: ResMut<AiStation>,
    sessions: Res<super::console::Sessions>,
    devices: Query<(Entity, &AiDevice)>,
    solids: Query<(Entity, &Transform, &Solid)>,
    // Disjoint from the console's crew query, which reads crew bodies.
    mut bodies: Query<(&Transform, &mut Body, &Chemist), Without<CrewMember>>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut radio: ResMut<RadioLog>,
) {
    if progress.phase != AiPhase::Purge || !hostile(world.campaign.as_deref(), &progress) {
        return;
    }
    let Some(core) = world.spots.get(CORE).map(|at| at.translation) else {
        return;
    };
    let dt = time.delta_secs().clamp(0.0, 0.25);
    let script = &world.script;
    let core_entity = devices
        .iter()
        .find(|(_, device)| device.role == DeviceRole::Core)
        .map(|(entity, _)| entity);
    let holder =
        progress.purge.holder.filter(|holder| {
            let Some(core_entity) = core_entity else {
                return false;
            };
            let Ok((at, body, chemist)) = bodies.get(*holder) else {
                return false;
            };
            sessions.active.iter().any(|s| {
                s.client == chemist.client && s.player == *holder && s.target == core_entity
            }) && !body.0.collapsed
                && crate::interaction::authority_target_in_reach(
                    at.translation,
                    core,
                    crate::interaction::REACH,
                )
                && !solids.iter().any(|(entity, solid_at, solid)| {
                    entity != core_entity
                        && crate::interaction::authority_segment_blocked(
                            at.translation,
                            core,
                            solid_at.translation,
                            solid.half_extents,
                        )
                })
        });
    progress.purge.holder = holder;
    if progress.purge.counter == Countermeasure::None
        && holder.is_some()
        && progress.purge.stage < 3
    {
        progress.purge.hold += dt;
        if progress.purge.hold >= script.purge.hold_seconds {
            progress.purge.hold = 0.0;
            progress.purge.stage += 1;
            progress.damage = progress.purge.stage;
            progress.purge.counter = match progress.purge.stage {
                1 => Countermeasure::Thermal { cooled: 0.0 },
                2 => Countermeasure::Shield,
                _ => Countermeasure::Choice,
            };
            progress.purge.heat_in = script.purge.heat_burst_seconds;
            let line = match progress.purge.counter {
                Countermeasure::Thermal { .. } => script.lines.purge_thermal.clone(),
                Countermeasure::Shield => script.lines.purge_shield.clone(),
                _ => script.choice_line(),
            };
            let event = match progress.purge.counter {
                Countermeasure::Thermal { .. } => dialogue::Event::Thermal,
                Countermeasure::Shield => dialogue::Event::Shield,
                _ => dialogue::Event::Choice,
            };
            let response = station.response(script, dialogue::Phase::Hostile, event, &line);
            radio.push(ops_line(script, response).urgent());
        }
    }
    if let Countermeasure::Thermal { .. } = progress.purge.counter {
        progress.purge.heat_in -= dt;
        if progress.purge.heat_in <= 0.0 {
            progress.purge.heat_in = script.purge.heat_burst_seconds;
            let ground = core - Vec3::Y * 0.95;
            for (at, mut body, chemist) in &mut bodies {
                let flat = Vec2::new(at.translation.x - ground.x, at.translation.z - ground.z);
                if body.0.collapsed || flat.length() > attacks::HEAT_RADIUS {
                    continue;
                }
                body.0.apply(chem_sim::Damage::of(
                    chem_sim::DamageKind::Burn,
                    Units::whole(10),
                ));
                felt.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: HazardFelt {
                        kind: HazardKind::Blast,
                        strength: 0.6,
                        from: Some(core),
                    },
                });
            }
        }
    }
}

/// Asks the Bridge crew to the order window once the AI has been reported:
/// filling their request is the authorized route to command access.
#[allow(clippy::too_many_arguments)]
pub(super) fn request_authorization(
    mut commands: Commands,
    time: Res<Time>,
    campaign: Option<Res<Campaign>>,
    arc: Option<Res<crate::arc::Script>>,
    db: Option<Res<ChemDb>>,
    station: Option<Res<StationData>>,
    script: Res<Script>,
    mut progress: ResMut<AiProgress>,
    live: Query<&CounterOrder>,
    waiting: Query<&CrewMember, crate::crew::NotResident>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let (Some(campaign), Some(arc), Some(db), Some(station)) = (campaign, arc, db, station) else {
        return;
    };
    let Some(id) = progress.campaign else { return };
    if !running(&campaign, &progress)
        || !progress.discovered
        || progress.access != Access::None
        || !matches!(progress.phase, AiPhase::Rogue | AiPhase::Purge)
        || live.iter().any(|order| order.campaign == id)
    {
        return;
    }
    let Some(step) = arc
        .0
        .antagonist(AntagId::Ai)
        .and_then(|def| def.counter_steps.first())
    else {
        return;
    };
    let left = progress
        .authorization_in
        .get_or_insert(script.authorization_first_seconds);
    *left -= time.delta_secs();
    if *left > 0.0 {
        return;
    }
    let Some(reagent) = db.reagents.id_of(&step.reagent) else {
        warn!(
            "rogue AI authorization names unknown reagent '{}'",
            step.reagent
        );
        progress.authorization_in = Some(script.authorization_retry_seconds);
        return;
    };
    let Some(crew_def) = station
        .crew
        .iter()
        .find(|crew| crew.role == step.role && intake.available(&crew.name))
    else {
        return;
    };
    let mut timer = Timer::from_seconds(script.authorization_retry_seconds, TimerMode::Once);
    let Some(mut context) = intake.admit_for(
        crate::order_intake::RequestSource::Counter,
        &crew_def.name,
        &mut timer,
        id,
    ) else {
        return;
    };
    // Saved with an accepted order, so a reload can put the step back.
    context.step = Some(0);
    let lane = waiting.iter().count() as f32 * 0.95;
    let Some(crew) =
        crate::crew::recall_or_spawn_crew_member(&mut commands, &mut residents, crew_def, lane)
    else {
        intake.cancel_admission(&crew_def.name);
        return;
    };
    commands.entity(crew).insert((
        crate::order_intake::PendingOrder::new(
            Order {
                reagent,
                specific: true,
                minimum_purity: 0.0,
                amount: deliverable_amount(&db, reagent, Units::whole(step.amount as i32)),
                plea: step.plea.clone(),
                patience: 300.0,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            },
            context,
        ),
        // Step 0 of the AI's arc entry is a bookkeeping slot: the arc spine
        // accepts it once and emits `CounterSupportApplied`.
        CounterOrder {
            campaign: id,
            step: 0,
        },
        crate::interaction::Interactable::new("Waiting to speak"),
    ));
    // If this one walks away unfilled, ask again later.
    progress.authorization_in = Some(script.authorization_retry_seconds);
}

/// The Bridge's request was filled: the chemists have command access.
pub(super) fn bank_authorization(
    mut applied: MessageReader<CounterSupportApplied>,
    arc: Option<Res<crate::arc::Script>>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
) {
    for support in applied.read() {
        if support.antag != AntagId::Ai
            || Some(support.campaign) != progress.campaign
            || progress.access != Access::None
        {
            continue;
        }
        progress.access = Access::Authorized;
        let line = arc
            .as_deref()
            .and_then(|arc| arc.0.antagonist(AntagId::Ai))
            .and_then(|def| def.counter_steps.first())
            .map(|step| step.delivered_line.clone())
            .unwrap_or_else(|| "The Bridge has authorized command access at the core.".into());
        radio.push(RadioEntry::new(RadioChannel::Bridge, line).positive());
    }
}
