//! The Spy's evidence chain and its public case file (plan section 5, P2).
//!
//! Evidence identifies a technique and a place before it identifies a person:
//!
//! 1. Engineering reports the clamp on the Bridge assay locker (a witness).
//! 2. Cutting the clamp reads its pairing tag, which points at an outgoing
//!    crate in Cargo's loading bay. The crate is now a known lead.
//! 3. Searching the crate opens a residue assignment for Chemistry. Independent
//!    lab traces can authorize an arrest; tags and canvass conclusions alone
//!    cannot. Direct sightings of illicit work or a carried cartridge still
//!    publicly expose the operative.
//!
//! The board's case line is a projection of discovered facts only
//! ([`SpyLead`], replicated on the locker), never of the private operation.
//!
//! Every report here is triggered by a crew member perceiving something, and
//! says what they perceived, never what the chemist should do about it.
//!
//! **The fallback lead.** A clamp nobody happens to walk past would leave the
//! whole operation unwitnessed. So an unreported clamp gets a routine
//! Engineering check after a while ([`run_panel_check`]): a resident walks to
//! the panel on their own feet, and whether they report it is the same sight
//! test as anyone else's. Nothing is aired when they set off.

use bevy::prelude::*;
use std::borrow::Cow;
use serde::{Deserialize, Serialize};

use super::{
    spy_active, CartridgeCustody, CrateState, OperativeCustody, Script, SpyDevice, SpyOperative,
    SpyPhase, SpyState, TamperState,
};
use crate::arc::discovery::{crew_sighting, where_seen, WitnessFollowup, SIGHT_METRES};
use crate::arc::{AntagId, Campaign};
use crate::body::Body;
use crate::crew::CrewMember;
use crate::lab::MapReady;
use crate::lab::Solid;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub(super) fn register(app: &mut App) {
    app.init_resource::<SpyCases>().add_systems(
        Update,
        (
            (update_case, run_panel_check).run_if(spy_active),
            // Ungated: the arc ending is what closes its cases, and
            // `spy_active` turns false on that same tick. Gated, the closing
            // branch never ran, the clamp's Tampering incident stayed open for
            // the rest of the session, and its open-incident cap stopped every
            // further Security accident.
            open_cases,
            // Ungated: a checker still walking when the arc ends goes back to
            // work all the same.
            return_walkers.after(crate::utility_ai::UtilityAiSet::Navigate),
        )
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

/// Which pieces of evidence have been read. Saved with the operation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CaseFile {
    pub clamp_read: bool,
    pub crate_read: bool,
    /// The operative's cover name is on the board.
    pub named: bool,
}

/// The one thing the board says about the operation right now: what is wrong,
/// where, and what to do about it. Public by construction.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpyLead {
    None,
    ClampOnLocker,
    ClampCut,
    #[serde(alias = "RelayAtCargo")]
    CrateAtCargo,
    CartridgeSafe,
    OperativeLoose,
    OperativeStranded,
    OperativeSurrendered,
    #[serde(alias = "RelayTransmitting")]
    CrateLoaded(Option<u32>),
    CartridgeStolen,
}

impl SpyLead {
    /// What the station has observed, in its own words. Hints, never orders.
    pub fn text(self) -> Option<Cow<'static, str>> {
        let text = match self {
            SpyLead::None => return None,
            SpyLead::ClampOnLocker => {
                "Someone has fitted a clamp to a panel on the Bridge. Nobody signed for the work."
            }
            SpyLead::ClampCut => {
                "The clamp on the Bridge is dead. Whoever fitted it went to a lot of trouble."
            }
            SpyLead::CrateAtCargo => {
                "The dead clamp was paired to a routing tag. It carries a Cargo outgoing-freight stamp."
            }
            // Also when he dropped it, or it came out of the crate onto the
            // floor: nobody has necessarily picked it up.
            SpyLead::CartridgeSafe => {
                "Whatever was worth the clamp is out of the locker, and nobody's carrying it off."
            }
            SpyLead::OperativeLoose => "A person of interest is still walking around the station.",
            SpyLead::OperativeStranded => {
                "The person of interest is hanging around Cargo with nowhere left to go."
            }
            SpyLead::OperativeSurrendered => "The person of interest has stopped resisting.",
            SpyLead::CrateLoaded(Some(remaining)) => return Some(format!(
                "A tagged crate in Cargo carries the cartridge. Cargo dispatches until it ships: {remaining}."
            ).into()),
            SpyLead::CrateLoaded(None) => {
                "One of the crates waiting to ship out of Cargo carries a tag that isn't on any manifest."
            }
            SpyLead::CartridgeStolen => "Security confirmed that the assay cartridge was taken from the Bridge. It has not left the station yet.",
        };
        Some(text.into())
    }
}

pub(crate) fn lead(op: &super::SpyOperation) -> SpyLead {
    if op.phase == SpyPhase::Resolved {
        return SpyLead::None;
    }
    if op.freight == CrateState::Loaded && op.crate_noticed {
        return SpyLead::CrateLoaded(op.dispatches_left);
    }
    if op.identified() {
        match op.custody {
            OperativeCustody::Surrendered => return SpyLead::OperativeSurrendered,
            OperativeCustody::Free if op.phase == SpyPhase::Stranded => {
                return SpyLead::OperativeStranded
            }
            OperativeCustody::Free => return SpyLead::OperativeLoose,
            _ => {}
        }
    }
    if op.case.clamp_read && matches!(op.freight, CrateState::Tagged | CrateState::Loaded) {
        return SpyLead::CrateAtCargo;
    }
    if op.cartridge == CartridgeCustody::World {
        return SpyLead::CartridgeSafe;
    }
    if op.pulled_out && matches!(op.cartridge, CartridgeCustody::Operative | CartridgeCustody::Crate) {
        return SpyLead::CartridgeStolen;
    }
    match op.tamper {
        TamperState::Installing | TamperState::Armed if op.tamper_reported => {
            SpyLead::ClampOnLocker
        }
        TamperState::Cut => SpyLead::ClampCut,
        _ => SpyLead::None,
    }
}

/// How often the crew get a chance to notice something.
const SIGHTING_SECONDS: f32 = 0.5;

type Witnesses<'w, 's> = Query<
    'w,
    's,
    (
        &'static CrewMember,
        &'static Transform,
        Option<&'static Body>,
    ),
    Without<SpyOperative>,
>;

#[allow(clippy::too_many_arguments)]
pub(super) fn update_case(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    devices: Query<(Entity, &SpyDevice, &Transform, Option<&SpyLead>)>,
    operatives: Query<&Transform, With<SpyOperative>>,
    crew: Witnesses,
    solids: Query<(&Transform, &Solid)>,
    mut clock: Local<f32>,
    smoke: crate::air::SmokeSight,
    mut sightings: crate::arc::discovery::Sightings,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let script = &script.0;
    let standing = || {
        crew.iter()
            .filter(|(_, _, body)| !body.is_some_and(|body| body.0.collapsed))
            .map(|(member, transform, _)| (member, transform.translation))
    };
    let device_at = |kind: fn(&SpyDevice) -> bool| {
        devices
            .iter()
            .find(|(_, device, ..)| kind(device))
            .map(|(_, _, transform, _)| transform.translation)
    };

    *clock += time.delta_secs();
    if *clock >= SIGHTING_SECONDS && op.phase != SpyPhase::Resolved {
        *clock = 0.0;
        // A clamp being fitted, or already fitted, is seen by whoever passes.
        if !op.tamper_reported && matches!(op.tamper, TamperState::Installing | TamperState::Armed)
        {
            let seen = device_at(|d| matches!(d, SpyDevice::Tamper(_))).and_then(|at| {
                crew_sighting(at, SIGHT_METRES, standing(), &solids, smoke.get()).map(|w| (w, at))
            });
            if let Some((witness, at)) = seen {
                op.tamper_reported = true;
                radio.push(
                    sightings.report(
                        AntagId::Spy,
                        &witness,
                        at,
                        script
                            .lines
                            .tamper_report
                            .replace("{where}", &where_seen(areas.as_deref(), at)),
                        WitnessFollowup::Account,
                    ),
                );
            }
        }
        // Caught at it: carrying the cassette. Plain enough that whoever sees
        // it says who, and Security can act on it.
        let caught_carrying = op.cartridge == CartridgeCustody::Operative;
        if !op.exposed && op.custody == OperativeCustody::Free && caught_carrying {
            let seen = operatives.single().ok().and_then(|transform| {
                let at = transform.translation;
                crew_sighting(at, SIGHT_METRES, standing(), &solids, smoke.get()).map(|w| (w, at))
            });
            if let Some((witness, at)) = seen {
                op.exposed = true;
                let text = op
                    .cover(script)
                    .fill(&script.lines.witnessed_carrying)
                    .replace("{where}", &where_seen(areas.as_deref(), at));
                radio.push(sightings.report(AntagId::Spy, &witness, at, text, WitnessFollowup::Account).urgent());
            }
        }
        // A loaded crate is noticed by Cargo's own people, who know what
        // ought to be on the manifest: a place, not a person.
        if !op.crate_noticed && op.freight == CrateState::Loaded {
            let cargo = standing().filter(|(member, _)| member.role == "Cargo");
            let heard = device_at(|d| matches!(d, SpyDevice::Crate(_))).and_then(|at| {
                crew_sighting(at, SIGHT_METRES, cargo, &solids, smoke.get()).map(|w| (w, at))
            });
            if let Some((witness, at)) = heard {
                op.crate_noticed = true;
                radio.push(
                    sightings
                        .report(
                            AntagId::Spy,
                            &witness,
                            at,
                            script
                                .lines
                                .crate_notice
                                .replace("{where}", &where_seen(areas.as_deref(), at)),
                            WitnessFollowup::Account,
                        )
                        .urgent(),
                );
            }
        }
    }

    // The clamp's pairing tag: read the moment it is cut.
    if op.tamper == TamperState::Cut && !op.case.clamp_read {
        op.case.clamp_read = true;
        if matches!(op.freight, CrateState::Tagged | CrateState::Loaded) {
            radio.push(RadioEntry::new(RadioChannel::Lab, script.lines.clamp_tag.clone()).urgent());
        }
    }
    // Searching opens a residue assignment. A routing tag is not identification.
    if op.freight == CrateState::Searched
        && op.cartridge != CartridgeCustody::Extracted
        && !op.case.crate_read
    {
        op.case.crate_read = true;
        radio.push(
            RadioEntry::new(
                RadioChannel::Lab,
                op.cover(script).fill(&script.lines.crate_tag),
            )
            .urgent(),
        );
    }
    // However they were exposed, the board names them once.
    if op.identified() && !op.case.named {
        op.case.named = true;
        let name = &op.cover(script).name;
        if let Some(arc) = campaign.active_by_id_mut(op.campaign) {
            if !arc.exposed.contains(name) {
                arc.exposed.push(name.clone());
            }
        }
    }

    let wanted = lead(op);
    for (entity, device, _, current) in &devices {
        if matches!(device, SpyDevice::Locker { .. }) && current != Some(&wanted) {
            commands.entity(entity).insert(wanted);
        }
    }
}

// ---------------------------------------------------------------------------
// The routine panel check
// ---------------------------------------------------------------------------

/// A resident walking over to look at the Bridge panel.
#[derive(Component)]
pub(super) struct PanelCheck;

/// Who can be sent on the check: an ordinary Engineering resident, at their
/// own work, on their feet.
type Checkers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Body,
        Option<&'static crate::utility_ai::CurrentAction>,
        &'static mut crate::utility_ai::ControlOwner,
        &'static mut crate::utility_ai::LocomotionOwner,
    ),
    (
        With<crate::crew::StationResident>,
        With<crate::utility_ai::UtilityAgent>,
        Without<SpyOperative>,
    ),
>;

/// Sends an Engineering resident to the panel once a clamp has gone
/// unreported for a while, and again later if that look missed it.
pub(super) fn run_panel_check(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    spots: Res<crate::lab::CrisisSpots>,
    mut state: ResMut<SpyState>,
    mut checkers: Checkers,
    walking: Query<(), With<PanelCheck>>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let def = script.0.panel_check;
    let clamp_on = matches!(op.tamper, TamperState::Installing | TamperState::Armed);
    if !clamp_on || op.tamper_reported || op.phase == SpyPhase::Resolved {
        op.panel_check_in = None;
        return;
    }
    let left = op.panel_check_in.get_or_insert(def.after_seconds);
    *left -= time.delta_secs();
    if *left > 0.0 || !walking.is_empty() {
        return;
    }
    let Some(panel) = script.0.site(&spots, super::SiteRole::Tamper) else {
        return;
    };
    let nearest = checkers
        .iter_mut()
        .filter(|(_, member, _, body, _, owner, _)| {
            member.role == "Engineering"
                && !body.0.collapsed
                && **owner == crate::utility_ai::ControlOwner::UtilityAction
        })
        .min_by(|a, b| {
            a.2.translation
                .distance(panel)
                .total_cmp(&b.2.translation.distance(panel))
        });
    let Some((entity, _, _, _, action, mut owner, mut locomotion)) = nearest else {
        // Everyone is busy or down: look again shortly.
        op.panel_check_in = Some(def.retry_seconds);
        return;
    };
    if crate::utility_ai::interrupt_utility_action(
        &mut commands,
        entity,
        action,
        &mut owner,
        &mut locomotion,
        crate::utility_ai::ControlOwner::ScriptedErrand,
        crate::utility_ai::LocomotionOwner::Errand,
    )
    .is_err()
    {
        op.panel_check_in = Some(def.retry_seconds);
        return;
    }
    // The floor beside the panel, never the clamp itself: an off-floor goal
    // can never be reached.
    crate::crew::send_on_errand(
        &mut commands,
        entity,
        crate::crew::ErrandGoal::Point(Vec3::new(panel.x, crate::crew::BODY_OFFSET, panel.z)),
    );
    commands.entity(entity).insert(PanelCheck);
    // If this look misses it, the next one comes round in the same time.
    op.panel_check_in = Some(def.after_seconds);
}

/// Hands a checker or an officer back to their own work the frame their walk
/// ends, before the ownership invariants see a scripted errand with no errand.
#[allow(clippy::type_complexity)]
pub(super) fn return_walkers(
    mut commands: Commands,
    mut resolved: MessageReader<crate::crew::ErrandResolved>,
    mut checkers: Query<
        (
            &mut crate::utility_ai::ControlOwner,
            &mut crate::utility_ai::LocomotionOwner,
        ),
        Or<(With<PanelCheck>, With<super::support::SpyWalk>)>,
    >,
) {
    for done in resolved.read() {
        let Ok((mut owner, mut locomotion)) = checkers.get_mut(done.walker) else {
            continue;
        };
        commands
            .entity(done.walker)
            .remove::<(PanelCheck, super::support::SpyWalk)>();
        if crate::utility_ai::try_handoff(
            &mut owner,
            crate::utility_ai::ControlOwner::ScriptedErrand,
            crate::utility_ai::ControlOwner::UtilityAction,
        )
        .is_ok()
        {
            *locomotion = crate::utility_ai::LocomotionOwner::None;
        }
    }
}

// ---------------------------------------------------------------------------
// Security's cases
// ---------------------------------------------------------------------------

/// The station incidents this operation has opened, one per thing found.
/// Not saved: the incident and investigation ledgers do not survive a reload
/// either, so after one the cases are opened afresh and canvassed again.
#[derive(Resource, Default)]
pub(super) struct SpyCases {
    campaign: Option<crate::arc::CampaignId>,
    clamp: Option<crate::utility_ai::IncidentId>,
    locker: Option<crate::utility_ai::IncidentId>,
}

/// Opens a real case for each thing found: the reported clamp (Tampering),
/// and the emptied locker beside it once anyone knows to look (Theft).
/// Security's investigators canvass them like any other covert incident, and
/// findings remain investigative leads; quiet identification requires lab traces.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_cases(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    mut state: ResMut<SpyState>,
    incidents: Option<ResMut<crate::utility_ai::IncidentLedger>>,
    mut created: Option<ResMut<Messages<crate::utility_ai::IncidentCreated>>>,
    mut resolved: Option<ResMut<Messages<crate::utility_ai::IncidentResolved>>>,
    mut cases: ResMut<SpyCases>,
    devices: Query<(Entity, &SpyDevice, &Transform)>,
) {
    use crate::utility_ai::{IncidentKind, JobDomain, Normalized};
    let (Some(_script), Some(op), Some(mut incidents)) = (script, state.0.as_mut(), incidents)
    else {
        return;
    };
    if cases.campaign != Some(op.campaign) {
        *cases = SpyCases {
            campaign: Some(op.campaign),
            ..default()
        };
    }
    // Every ending the operation reaches itself sets `Resolved`; an arc the
    // director retires from outside does not, and its cases must close too.
    if op.phase == SpyPhase::Resolved || !super::spy_active(campaign) {
        for id in [cases.clamp.take(), cases.locker.take()]
            .into_iter()
            .flatten()
        {
            if incidents.resolve(id).is_ok() {
                if let Some(resolved) = resolved.as_deref_mut() {
                    resolved.write(crate::utility_ai::IncidentResolved { id });
                }
            }
        }
        return;
    }
    let cases = &mut *cases;
    // A reload empties the ledger: open the case again.
    for slot in [&mut cases.clamp, &mut cases.locker] {
        if slot.is_some_and(|id| incidents.get(id).is_none()) {
            *slot = None;
        }
    }

    let found = |wanted: fn(&SpyDevice) -> bool| {
        devices
            .iter()
            .find(|(_, device, _)| wanted(device))
            .map(|(entity, _, transform)| (entity, transform.translation))
    };
    let mut open = |kind, (subject, at): (Entity, Vec3)| {
        // The floor beneath it, in case anyone walks to the case's location.
        let floor = Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z);
        let severity = Normalized::new(0.5).expect("a literal in range");
        let id = incidents
            .create(
                kind,
                JobDomain::Security,
                subject,
                None,
                floor,
                severity,
                time.elapsed_secs(),
            )
            .ok()?;
        if let Some(created) = created.as_deref_mut() {
            created.write(crate::utility_ai::IncidentCreated {
                id,
                kind,
                department: JobDomain::Security,
                subject,
                location: floor,
                severity,
            });
        }
        Some(id)
    };
    if cases.clamp.is_none()
        && op.tamper_reported
        && matches!(op.tamper, TamperState::Installing | TamperState::Armed)
    {
        if let Some(clamp) = found(|d| matches!(d, SpyDevice::Tamper(_))) {
            cases.clamp = open(IncidentKind::Tampering, clamp);
        }
    }
    if cases.locker.is_none() && op.tampering_known() {
        if let Some(locker) = found(|d| {
            matches!(
                d,
                SpyDevice::Locker {
                    holds_cartridge: false
                }
            )
        }) {
            cases.locker = open(IncidentKind::Theft, locker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op() -> super::super::SpyOperation {
        let script: super::super::SpyScript =
            ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
        super::super::SpyOperation::new(crate::arc::CampaignId(1), &script)
    }

    #[test]
    fn an_unreported_clamp_is_not_on_the_board() {
        let mut op = op();
        op.phase = SpyPhase::InstallTamper;
        op.tamper = TamperState::Installing;
        assert_eq!(lead(&op), SpyLead::None);
        op.tamper_reported = true;
        assert_eq!(lead(&op), SpyLead::ClampOnLocker);
    }

    #[test]
    fn a_planted_relay_is_a_lead_only_once_the_clamp_is_read() {
        let mut op = op();
        op.phase = SpyPhase::Restock;
        op.freight = CrateState::Tagged;
        op.tamper = TamperState::Cut;
        assert_eq!(lead(&op), SpyLead::ClampCut);
        op.case.clamp_read = true;
        assert_eq!(lead(&op), SpyLead::CrateAtCargo);
    }

    #[test]
    fn a_transmitting_relay_outranks_everything_and_resolution_clears_it() {
        let mut op = op();
        op.phase = SpyPhase::Shipping;
        op.exposed = true;
        op.freight = CrateState::Loaded;
        assert_eq!(
            lead(&op),
            SpyLead::OperativeLoose,
            "nobody has heard it yet"
        );
        op.crate_noticed = true;
        op.dispatches_left = Some(2);
        assert_eq!(lead(&op), SpyLead::CrateLoaded(Some(2)));
        assert!(lead(&op).text().unwrap().contains("ships: 2"));
        op.phase = SpyPhase::Resolved;
        assert_eq!(lead(&op), SpyLead::None);
    }

    #[test]
    fn every_lead_but_none_is_an_observation_not_an_order() {
        for lead in [
            SpyLead::ClampOnLocker,
            SpyLead::ClampCut,
            SpyLead::CrateAtCargo,
            SpyLead::CartridgeSafe,
            SpyLead::OperativeLoose,
            SpyLead::OperativeStranded,
            SpyLead::OperativeSurrendered,
            SpyLead::CrateLoaded(Some(2)),
            SpyLead::CartridgeStolen,
        ] {
            let text = lead.text().expect("text");
            for order in ["Lead:", "cut it", "seize", "secure them", "Stop"] {
                assert!(!text.contains(order), "{text}");
            }
        }
        assert!(SpyLead::None.text().is_none());
    }
}
