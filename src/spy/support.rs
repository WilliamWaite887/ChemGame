//! Security acting on the chemist's behalf: rule 4G.2 of
//! `docs/antagonist-expansion-plan.md`, the order window as a remote control.
//!
//! Once the station knows an operation is under way, a Security officer asks
//! at the window for a sedative. Delivering it banks doses. When the operative
//! is exposed or their relay starts transmitting, an officer walks over in
//! person and tries to put them down, then secures them. It is the solo route
//! and deliberately the worse one: the officer walks from Security at an
//! ordinary pace, each attempt can fail, and the doses run out. A chemist in
//! person is faster and surer.
//!
//! Rides the ordinary department-request pipeline (`CounterOrder` →
//! `arc::CounterSupportApplied`), so grading, patience and the queue are the
//! same as any other request.

use bevy::prelude::*;
use chem_sim::{StatusKind, Units};
use serde::{Deserialize, Serialize};

use super::{
    spawn_cartridge, spy_active, CartridgeCustody, OperativeCustody, OperativeDef, Script,
    SpyOperative, SpyPhase, SpyState,
};
use crate::arc::{ArcOutcome, Campaign, CounterSupportApplied};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::crew::{CrewDef, CrewMember, CrewRoute, Errand, ErrandGoal};
use crate::lab::MapReady;
use crate::orders::{deliverable_amount, CounterOrder, Order, StationData};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub(super) fn register(app: &mut App) {
    app.add_message::<CounterSupportApplied>().add_systems(
        Update,
        (bank_support, request_support, run_officer)
            .chain()
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(spy_active)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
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
    pub officer: OperativeDef,
    /// Chance each attempt actually lands.
    pub success_chance: f64,
    pub attempt_seconds: f32,
    pub sedation_seconds: f32,
    pub sedation_intensity: f32,
    pub dispatched_line: String,
    pub missed_line: String,
    pub dry_line: String,
    pub secured_line: String,
}

/// Host-only: the officer answering on the chemist's behalf.
#[derive(Component, Default)]
pub struct SupportOfficer {
    attempt_left: Option<f32>,
}

/// How close the officer must be to dose or cuff someone.
const OFFICER_REACH: f32 = 1.6;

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
    let known = op.tamper_reported || op.exposed;
    if !known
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
        Has<crate::utility_ai::ReturnedOnDischarge>,
    ),
    (With<SpyOperative>, Without<SupportOfficer>),
>;

/// The officer's whole job: walk over, try to sedate, then secure.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_officer(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut operatives: Operatives,
    mut officers: Query<(Entity, &Transform, &mut SupportOfficer, Has<Errand>)>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let def = &script.0.support;
    let officer = officers.single_mut().ok();
    let operative = operatives.single_mut().ok();

    // Security only moves on what the station can see: an exposed operative,
    // or a relay already transmitting.
    // Security only moves on what the station has seen or heard: an exposed
    // operative, or a relay someone heard transmitting.
    let called = op.exposed
        || (op.extraction_warned && op.transmitter == super::TransmitterState::Transmitting);
    let down = operative.as_ref().is_some_and(|(_, _, body, blood, in_medical)| {
        super::helpless(body, blood.as_deref(), *in_medical)
    });
    let useful = op.support.doses > 0 || (down && op.exposed);
    let wanted = op.support.delivered
        && called
        && useful
        && op.custody == OperativeCustody::Free
        && operative.is_some();

    let Some((officer, officer_at, mut duty, walking)) = officer else {
        if wanted {
            let entity = crate::crew::spawn_crew_member(
                &mut commands,
                &CrewDef {
                    name: def.officer.name.clone(),
                    role: def.officer.role.clone(),
                    color: def.officer.color,
                },
                0.0,
            );
            commands
                .entity(entity)
                .remove::<CrewRoute>()
                .insert(SupportOfficer::default());
            // Their arrival is itself public: Security names the operative.
            op.exposed = true;
            radio.push(
                RadioEntry::new(RadioChannel::Security, def.dispatched_line.clone())
                    .speaker("Warden Bex")
                    .urgent(),
            );
        } else if op.support.delivered
            && op.support.doses == 0
            && !op.support.exhausted_said
            && called
            && !down
        {
            op.support.exhausted_said = true;
            radio.push(
                RadioEntry::new(RadioChannel::Security, def.dry_line.clone()).speaker("Warden Bex"),
            );
        }
        return;
    };
    if !wanted {
        commands.entity(officer).despawn();
        return;
    }
    let Some((operative, target_at, _, blood, _)) = operative else {
        return;
    };
    let from = officer_at.translation;
    let at = target_at.translation;
    let near = Vec2::new(from.x - at.x, from.z - at.z).length() <= OFFICER_REACH
        && (from.y - at.y).abs() < 1.2;

    if !near {
        duty.attempt_left = None;
        if !walking {
            crate::crew::send_on_errand_with_reach(
                &mut commands,
                officer,
                ErrandGoal::Target(operative),
                OFFICER_REACH * 0.7,
            );
        }
        return;
    }

    if down && op.exposed {
        // Cuffs on someone who cannot fight back.
        if op.cartridge == CartridgeCustody::Operative {
            op.cartridge = CartridgeCustody::World;
            spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
        }
        op.custody = OperativeCustody::Secured;
        op.phase = SpyPhase::Resolved;
        op.work_left = None;
        commands.entity(operative).despawn();
        commands.entity(officer).despawn();
        if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
            crate::arc::finish_with_line(
                arc,
                spy,
                ArcOutcome::StoppedByDepartments,
                &mut radio,
                Some(&def.secured_line),
            );
        }
        return;
    }

    let left = match duty.attempt_left {
        None => {
            commands.entity(officer).remove::<Errand>();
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
        Some(left) => left - time.delta_secs(),
    };
    if left > 0.0 {
        duty.attempt_left = Some(left);
        return;
    }
    duty.attempt_left = None;
    op.support.doses = op.support.doses.saturating_sub(1);
    if rand::random::<f64>() < def.success_chance {
        if let Some(mut blood) = blood {
            blood.0.add_status(
                StatusKind::Sedated,
                def.sedation_seconds,
                def.sedation_intensity,
            );
        }
    } else {
        radio.push(
            RadioEntry::new(RadioChannel::Security, def.missed_line.clone())
                .speaker(&def.officer.name)
                .negative(),
        );
    }
}
