//! Security acting on the chemist's behalf: rule 4G.2 of
//! `docs/antagonist-expansion-plan.md`, the order window as a remote control.
//!
//! Security's own residents answer the operation ([`respond`]). A loaded
//! crate Cargo noticed sends an officer to search it; the cartridge comes out
//! and the routing tag names him (`case`). A named operative is hunted by up to two
//! officers with the same leashed `combat::Pursuit` they use on an assailant,
//! and cuffed once he is down or gives up. Outrun them and they lose him.
//!
//! The window is the remote control. Once the tampering is known, Security
//! asks for a sedative; delivered, it banks doses the hunters try at arm's
//! length. Each attempt can miss, which is where the dice roll lives. Without
//! it they brawl, which is slower. A chemist in person is faster and surer.
//!
//! Rides the ordinary department-request pipeline (`CounterOrder` →
//! `arc::CounterSupportApplied`), so grading, patience and the queue are the
//! same as any other request.

use bevy::prelude::*;
use chem_sim::{StatusKind, Units};
use serde::{Deserialize, Serialize};

use super::{
    spawn_cartridge, spy_active, CartridgeCustody, OperativeCustody, Script, SpyOperative,
    SpyPhase, SpyState,
};
use crate::arc::{ArcOutcome, Campaign, CounterSupportApplied};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::combat::security::{SECURITY_HIT_BRUTE, SECURITY_HIT_EVERY, SECURITY_SPEED};
use crate::combat::{AggroCooldown, Pursuit};
use crate::crew::{CrewMember, CrewRoute, ErrandGoal, StationResident};
use crate::lab::MapReady;
use crate::orders::{deliverable_amount, CounterOrder, Order, StationData};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::utility_ai::{ControlOwner, CurrentAction, LocomotionOwner, UtilityAgent};

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (
            (bank_support, request_support, respond)
                .chain()
                .run_if(spy_active),
            // Outside the gate on purpose: it is what runs once the arc is over.
            clear_resolved,
        )
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

/// The operation is over, however it ended: anyone still hunting on its
/// behalf goes back to work. `respond` stops with the arc, so it cannot.
pub(super) fn clear_resolved(
    mut commands: Commands,
    state: Res<SpyState>,
    mut hunters: Query<(Entity, &mut ControlOwner, &mut LocomotionOwner), With<SpyPursuer>>,
) {
    if state
        .0
        .as_ref()
        .is_none_or(|op| op.phase == SpyPhase::Resolved)
    {
        for (officer, mut owner, mut locomotion) in &mut hunters {
            crate::combat::stand_down(
                &mut commands,
                officer,
                Some(&mut *owner),
                Some(&mut *locomotion),
                None,
            );
            commands.entity(officer).remove::<SpyPursuer>();
        }
    }
}

/// Saved with the operation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SecuritySupport {
    /// Sedative attempts Security can still make.
    pub doses: u32,
    /// The request has been fulfilled once; it is not asked again.
    pub delivered: bool,
    /// Seconds until Security next asks. `None` until the operation is known.
    pub request_in: Option<f32>,
    /// Security ran dry with the operative still standing; said once.
    pub exhausted_said: bool,
    /// Security has moved on a named operative; said once.
    #[serde(default)]
    pub called_out: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SupportDef {
    /// Asked for exactly: the doses are sedation, so a lookalike will not do.
    pub reagent: String,
    pub amount: u32,
    pub plea: String,
    pub delivered_line: String,
    pub doses: u32,
    /// After the station first learns of the operation.
    pub first_request_seconds: f32,
    /// After an unfilled request walks away.
    pub retry_seconds: f32,
    pub patience_seconds: f32,
    /// Chance each attempt actually lands.
    pub success_chance: f64,
    pub attempt_seconds: f32,
    pub sedation_seconds: f32,
    pub sedation_intensity: f32,
    pub dispatched_line: String,
    /// Shouted by an officer taking up the chase.
    pub halt_line: String,
    pub missed_line: String,
    pub dry_line: String,
    pub secured_line: String,
}

/// Host-only: an officer hunting the operative.
#[derive(Component, Default)]
pub(super) struct SpyPursuer {
    /// Seconds left on a sedative attempt in progress.
    attempt_left: Option<f32>,
}

/// Host-only: an officer walking over to look or to cuff. Handed back to
/// their own work when the walk ends (`case::return_walkers`).
#[derive(Component)]
pub(super) struct SpyWalk;

/// How close an officer must be to dose or cuff someone.
const OFFICER_REACH: f32 = 1.6;
/// How close an officer must be to take up the chase rather than walk over.
const CHASE_METRES: f32 = 12.0;
/// How close an officer must be to the flagged crate to go through it.
const CRATE_REACH: f32 = 2.0;
/// More than two is a crowd, and leaves Security's own work unstaffed.
const MAX_HUNTERS: usize = 2;

pub(super) fn bank_support(
    script: Option<Res<Script>>,
    mut applied: MessageReader<CounterSupportApplied>,
    mut state: ResMut<SpyState>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        applied.clear();
        return;
    };
    let def = &script.0.support;
    for support in applied.read() {
        if support.antag != crate::arc::AntagId::Spy
            || support.campaign != op.campaign
            || op.support.delivered
        {
            continue;
        }
        op.support.delivered = true;
        op.support.doses += def.doses;
        radio.push(
            RadioEntry::new(RadioChannel::Security, def.delivered_line.clone())
                .speaker("Warden Bex")
                .positive(),
        );
    }
}

/// Sends a Security officer to the window once the operation is known.
#[allow(clippy::too_many_arguments)]
pub(super) fn request_support(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    station: Option<Res<StationData>>,
    script: Option<Res<Script>>,
    mut state: ResMut<SpyState>,
    live: Query<&CounterOrder>,
    waiting: Query<&CrewMember, crate::crew::NotResident>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let (Some(station), Some(script), Some(op)) = (station, script, state.0.as_mut()) else {
        return;
    };
    let def = &script.0.support;
    if !op.tampering_known()
        || op.support.delivered
        || op.phase == SpyPhase::Resolved
        || live.iter().any(|order| order.campaign == op.campaign)
    {
        return;
    }
    let left = op
        .support
        .request_in
        .get_or_insert(def.first_request_seconds);
    *left -= time.delta_secs();
    if *left > 0.0 {
        return;
    }
    let Some(reagent) = db.reagents.id_of(&def.reagent) else {
        warn!("spy support names unknown reagent '{}'", def.reagent);
        op.support.request_in = Some(def.retry_seconds);
        return;
    };
    let Some(crew_def) = station
        .crew
        .iter()
        .find(|crew| crew.role == "Security" && intake.available(&crew.name))
    else {
        return;
    };
    let mut timer = Timer::from_seconds(def.retry_seconds, TimerMode::Once);
    let Some(mut context) = intake.admit_for(
        crate::order_intake::RequestSource::Counter,
        &crew_def.name,
        &mut timer,
        op.campaign,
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
                amount: deliverable_amount(&db, reagent, Units::whole(def.amount as i32)),
                plea: def.plea.clone(),
                patience: def.patience_seconds,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            },
            context,
        ),
        // Step 0 of the Spy's arc entry is only a bookkeeping slot: the arc
        // spine accepts it once and emits `CounterSupportApplied`.
        CounterOrder {
            campaign: op.campaign,
            step: 0,
        },
        crate::interaction::Interactable::new("Waiting to speak"),
    ));
    // If this one walks away unfilled, ask again later.
    op.support.request_in = Some(def.retry_seconds);
}

type Operatives<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Body,
        Option<&'static mut Bloodstream>,
        Option<&'static ControlOwner>,
    ),
    With<SpyOperative>,
>;

/// Security's own residents, whoever is on shift.
type Officers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
        Option<&'static CurrentAction>,
        &'static mut ControlOwner,
        &'static mut LocomotionOwner,
        Option<&'static mut SpyPursuer>,
        Has<SpyWalk>,
        Has<Pursuit>,
        Has<AggroCooldown>,
    ),
    (
        With<UtilityAgent>,
        With<StationResident>,
        Without<SpyOperative>,
    ),
>;

pub(super) fn on_duty(member: &CrewMember, body: &Body, blood: Option<&Bloodstream>) -> bool {
    member.role == "Security"
        && !body.0.collapsed
        && !blood.is_some_and(|blood| {
            blood.0.incapacitated() || blood.0.status(StatusKind::Pacified).intensity > 0.0
        })
}

fn flat_distance(a: Vec3, b: Vec3) -> f32 {
    Vec2::new(a.x - b.x, a.z - b.z).length()
}

/// Security's whole answer to the operation, done by its own residents:
/// search a crate Cargo noticed, hunt a named operative, dose him if the
/// chemist sent the sedative, and cuff him once he is down or gives up.
#[allow(clippy::too_many_arguments)]
pub(super) fn respond(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    spots: Res<crate::lab::CrisisSpots>,
    mut operatives: Operatives,
    mut officers: Officers,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let spy = &script.0;
    let def = &spy.support;
    let Ok((operative, spy_at, spy_body, mut blood, spy_owner)) = operatives.single_mut() else {
        return;
    };
    let at = spy_at.translation;
    let medical = super::under_medical(spy_owner);
    let down = super::helpless(spy_body, blood.as_deref(), medical);
    let quiet = op.evidence_named && !op.exposed && op.cartridge == CartridgeCustody::Locker;
    let hunt =
        op.identified() && !quiet && op.custody == OperativeCustody::Free && !down && !medical;
    let cuff = op.securable(down) && !medical;
    let dt = time.delta_secs();

    // Anyone who can be sent: on their feet, at their own work.
    let free = |owner: &ControlOwner, pursuing: bool, cooling: bool| {
        *owner == ControlOwner::UtilityAction && !pursuing && !cooling
    };

    // Cuffs, by whichever officer is standing over him.
    if cuff {
        let arresting = officers
            .iter()
            .find(|(_, member, transform, body, blood, ..)| {
                on_duty(member, body, *blood)
                    && flat_distance(transform.translation, at) <= OFFICER_REACH
                    && (transform.translation.y - at.y).abs() < 1.2
            })
            .map(|(_, member, ..)| member.name.clone());
        if let Some(officer) = arresting {
            if op.cartridge == CartridgeCustody::Operative {
                op.cartridge = CartridgeCustody::World;
                spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
            }
            super::give_up_the_crate(&mut commands, spy, op, &spots);
            op.custody = OperativeCustody::Secured;
            op.phase = SpyPhase::Resolved;
            super::custody::take_into_custody(
                &mut commands,
                operative,
                spy_body.0.collapsed,
                &op.cover(spy).name,
            );
            if let (Some(arc), Some(arc_state)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                let line = op
                    .cover(spy)
                    .fill(&def.secured_line)
                    .replace("{officer}", &officer);
                crate::arc::finish_with_line(
                    arc,
                    arc_state,
                    ArcOutcome::StoppedByDepartments,
                    &mut radio,
                    Some(&line),
                );
            }
            return;
        }
    }

    // The crate Cargo flagged, searched by whichever officer reaches it.
    let freight_site = spy.site(&spots, super::SiteRole::Freight);
    if let Some(site) =
        freight_site.filter(|_| op.crate_noticed && op.freight == super::CrateState::Loaded)
    {
        let searcher = officers
            .iter()
            .find(|(_, member, transform, body, blood, ..)| {
                on_duty(member, body, *blood)
                    && flat_distance(transform.translation, site) <= CRATE_REACH
            })
            .map(|(_, member, ..)| member.name.clone());
        if let Some(officer) = searcher {
            if super::search_crate(&mut commands, op, site) {
                radio.push(
                    RadioEntry::new(RadioChannel::Security, spy.lines.crate_searched.clone())
                        .speaker(&officer)
                        .urgent(),
                );
            }
        }
    }

    // Hunters stand down once there is nothing left to hunt; on a lost trail
    // `combat` has already stood them down.
    let mut hunters = 0;
    for (
        officer,
        member,
        transform,
        body,
        officer_blood,
        _,
        mut owner,
        mut locomotion,
        pursuer,
        _,
        pursuing,
        _,
    ) in &mut officers
    {
        let Some(mut pursuer) = pursuer else {
            continue;
        };
        if !pursuing {
            commands.entity(officer).remove::<SpyPursuer>();
            continue;
        }
        if !hunt || !on_duty(member, body, officer_blood) {
            crate::combat::stand_down(
                &mut commands,
                officer,
                Some(&mut *owner),
                Some(&mut *locomotion),
                None,
            );
            commands.entity(officer).remove::<SpyPursuer>();
            continue;
        }
        hunters += 1;
        // The sedative, if the chemist sent it: tried at arm's length.
        let close = flat_distance(transform.translation, at) <= OFFICER_REACH;
        if !close || op.support.doses == 0 {
            pursuer.attempt_left = None;
            continue;
        }
        let left = match pursuer.attempt_left {
            None => {
                crate::stagecraft::action(
                    &mut commands,
                    crate::stagecraft::ActionCue {
                        actor: officer,
                        item: None,
                        kind: crate::stagecraft::ActionKind::Inject,
                        target: at,
                    },
                );
                def.attempt_seconds
            }
            Some(left) => left - dt,
        };
        if left > 0.0 {
            pursuer.attempt_left = Some(left);
            continue;
        }
        pursuer.attempt_left = None;
        op.support.doses -= 1;
        if rand::random::<f64>() < def.success_chance {
            if let Some(blood) = blood.as_deref_mut() {
                blood.0.add_status(
                    StatusKind::Sedated,
                    def.sedation_seconds,
                    def.sedation_intensity,
                );
            }
        } else {
            radio.push(
                RadioEntry::new(RadioChannel::Security, def.missed_line.clone())
                    .speaker(&member.name)
                    .negative(),
            );
        }
        if op.support.doses == 0 && !op.support.exhausted_said {
            op.support.exhausted_said = true;
            radio.push(
                RadioEntry::new(RadioChannel::Security, op.cover(spy).fill(&def.dry_line))
                    .speaker("Warden Bex"),
            );
        }
    }

    let walking = officers
        .iter()
        .any(|(_, member, _, _, _, _, _, _, _, walk, ..)| walk && member.role == "Security");

    if hunt && hunters < MAX_HUNTERS {
        // Close enough to take up the chase: they set off at a run.
        let mut recruits: Vec<(Entity, f32)> = officers
            .iter()
            .filter(
                |(_, member, transform, body, blood, _, owner, _, _, _, pursuing, cooling)| {
                    on_duty(member, body, *blood)
                        && free(owner, *pursuing, *cooling)
                        && transform.translation.distance(at) <= CHASE_METRES
                },
            )
            .map(|(entity, _, transform, ..)| (entity, transform.translation.distance(at)))
            .collect();
        recruits.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (entity, _) in recruits.into_iter().take(MAX_HUNTERS - hunters) {
            let Ok((_, _, transform, _, _, action, mut owner, mut locomotion, ..)) =
                officers.get_mut(entity)
            else {
                continue;
            };
            let from = transform.translation;
            if crate::utility_ai::interrupt_utility_action(
                &mut commands,
                entity,
                action,
                &mut owner,
                &mut locomotion,
                ControlOwner::Pursuit,
                LocomotionOwner::Pursuit,
            )
            .is_err()
            {
                continue;
            }
            commands.entity(entity).remove::<CrewRoute>().insert((
                Pursuit::new(SECURITY_SPEED, SECURITY_HIT_EVERY, SECURITY_HIT_BRUTE)
                    .with_notice()
                    .at(operative),
                SpyPursuer::default(),
            ));
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: entity,
                    item: None,
                    kind: crate::stagecraft::ActionKind::CultNotice,
                    target: from,
                },
            );
            crate::speech::say(
                &mut commands,
                entity,
                op.cover(spy).fill(&def.halt_line),
                crate::speech::SpeechTone::Urgent,
            );
            hunters += 1;
            call_out(op, spy, &mut radio);
        }
    }

    // Where nobody is near enough: someone walks over, briskly. A named
    // operative is fetched; a crate Cargo flagged is gone through.
    // Toward where he is, not toward him: an errand cannot take a body on an
    // errand of its own (any walk he is making) as its goal, and gives up the
    // same frame.
    let goal = if (hunt && hunters == 0) || cuff {
        Some(ErrandGoal::Point(Vec3::new(
            at.x,
            crate::crew::BODY_OFFSET,
            at.z,
        )))
    } else if op.crate_noticed && op.freight == super::CrateState::Loaded {
        freight_site
            .map(|site| ErrandGoal::Point(Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z)))
    } else {
        None
    };
    let Some(goal) = goal else {
        return;
    };
    if walking {
        return;
    }
    let toward = match goal {
        ErrandGoal::Point(point) => point,
        ErrandGoal::Target(_) => at,
    };
    let nearest = officers
        .iter()
        .filter(
            |(_, member, _, body, blood, _, owner, _, _, _, pursuing, cooling)| {
                on_duty(member, body, *blood) && free(owner, *pursuing, *cooling)
            },
        )
        .min_by(|a, b| {
            a.2.translation
                .distance(toward)
                .total_cmp(&b.2.translation.distance(toward))
        })
        .map(|(entity, ..)| entity);
    let Some(entity) = nearest else {
        return;
    };
    let Ok((_, _, _, _, _, action, mut owner, mut locomotion, ..)) = officers.get_mut(entity)
    else {
        return;
    };
    if crate::utility_ai::interrupt_utility_action(
        &mut commands,
        entity,
        action,
        &mut owner,
        &mut locomotion,
        ControlOwner::ScriptedErrand,
        LocomotionOwner::Errand,
    )
    .is_err()
    {
        return;
    }
    crate::crew::send_on_urgent_errand(&mut commands, entity, goal, OFFICER_REACH * 0.7);
    commands.entity(entity).insert(SpyWalk);
    if hunt {
        call_out(op, spy, &mut radio);
    }
}

/// Said once per operation, when Security first moves on a named operative.
fn call_out(op: &mut super::SpyOperation, spy: &super::SpyScript, radio: &mut RadioLog) {
    if op.support.called_out {
        return;
    }
    op.support.called_out = true;
    radio.push(
        RadioEntry::new(
            RadioChannel::Security,
            op.cover(spy).fill(&spy.support.dispatched_line),
        )
        .speaker("Warden Bex")
        .urgent(),
    );
}
