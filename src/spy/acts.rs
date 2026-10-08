//! The operative's plot as ordinary utility acts.
//!
//! Same contract as `utility_ai::covert` and `utility_ai::cult_acts`: the
//! operative is a utility resident with a cover job, and each step of the theft
//! is an opportunity scored alongside that job. He walks there on the ordinary
//! nav, works in plain view for the step's time, and loses to a casualty like
//! anyone else. Nothing here moves a body.
//!
//! [`offer_spy_acts`] offers the one step the plot needs next.
//! [`apply_spy_acts`] commits it when the selector reports the work done, after
//! rechecking what a finished walk does not prove: still the step the plot
//! wants, still at the site, still able, and (for the two acts that would give
//! him away) still unwatched. A `Prevented` step changes nothing. Only an
//! `Applied` one advances the plot, and the acknowledgement ledger stops a
//! replayed completion from advancing it twice.

use bevy::prelude::*;

use super::{
    able, at_site, pressure_scale, spawn_cartridge, CartridgeCustody, CrateState, OperativeCustody,
    Script, SiteRole, SpyDevice, SpyOperation, SpyOperative, SpyPhase, SpyState, TamperState,
};
use crate::arc::{ArcOutcome, Campaign, CampaignId};
use crate::body::{Bloodstream, Body};
use crate::crew::{CrewMember, StationResident};
use crate::lab::CrisisSpots;
use crate::player::Chemist;
use crate::radio::RadioLog;
use crate::utility_ai::{
    stable_text_key, ActionResult, ActionTarget, ConsequenceFailure as Failure,
    ConsequenceResult as Outcome, ControlOwner, CovertSight, Normalized, ReservationKey, Stimulus,
    StimulusKind, UtilityActionId, UtilityActionResolved, UtilityAgent, UtilityBucket,
    UtilityConsequenceLedger, UtilityConsequenceResolved, UtilityOpportunity,
    UtilityOpportunityBuffer,
};

/// One step of the plot, as the selector sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Tag an outgoing crate in Cargo's bay for pickup. Looks like Cargo work.
    Tag,
    /// Clamp the tamper module onto the Bridge panel. Does not.
    Fit,
    /// Fetch another module from the cache after one was cut.
    Restock,
    /// Slip an outside-sourced drug into the mark's drink.
    Dose,
    /// Remain with the mark while the swallowed dose absorbs.
    Listen,
    /// Lift a keycard off one of the Bridge crew, the mark being closed to him.
    Lift,
    /// Open the assay locker with the armed clamp and take the cartridge.
    Open,
    /// Stash the cartridge in the tagged crate. Cargo ships it from there.
    Stash,
    /// Loiter by the crates: watching his shipment, waiting for room to
    /// stash, or with nowhere left to go.
    Hold,
    /// Walk off the station through Cargo, operation abandoned.
    Leave,
}

impl Step {
    const ALL: [Step; 10] = [
        Step::Tag,
        Step::Fit,
        Step::Restock,
        Step::Dose,
        Step::Listen,
        Step::Lift,
        Step::Open,
        Step::Stash,
        Step::Hold,
        Step::Leave,
    ];

    fn name(self) -> &'static str {
        match self {
            Step::Tag => "tag",
            Step::Fit => "fit",
            Step::Restock => "restock",
            Step::Dose => "dose",
            Step::Listen => "listen",
            Step::Lift => "lift",
            Step::Open => "open",
            Step::Stash => "stash",
            Step::Hold => "hold",
            Step::Leave => "leave",
        }
    }

    /// Stable per step and per operation, so hysteresis holds frame to frame
    /// and an old operation's completion can never be read as a new one's.
    pub(super) fn key(self, campaign: CampaignId) -> u64 {
        stable_text_key(&format!("spy.{}.{}", self.name(), campaign.0))
    }

    fn of_key(key: u64, campaign: CampaignId) -> Option<Step> {
        Step::ALL.into_iter().find(|step| step.key(campaign) == key)
    }

    /// The fixed site, for the steps done at one. Dosing, listening and lifting are
    /// done to a person, wherever they are.
    fn site(self) -> Option<SiteRole> {
        Some(match self {
            Step::Tag | Step::Stash | Step::Hold => SiteRole::Freight,
            Step::Leave => SiteRole::Departure,
            Step::Fit => SiteRole::Tamper,
            Step::Restock => SiteRole::Cache,
            Step::Open => SiteRole::Locker,
            Step::Dose | Step::Listen | Step::Lift => return None,
        })
    }

    /// Acts nobody does in front of a witness: offered only unobserved, and
    /// called off at commit if someone is watching after all.
    fn covert(self) -> bool {
        matches!(self, Step::Fit | Step::Open | Step::Lift | Step::Dose)
    }
}

/// What the plot needs done next. `None` while there is nothing to do yet
/// (cover, resolved) or the operation must first change its mind (`replan`).
pub(super) fn wanted(op: &SpyOperation, script: &super::SpyScript) -> Option<Step> {
    if op.evidence_named && !op.exposed && op.cartridge == CartridgeCustody::Locker {
        return None;
    }
    Some(match op.phase {
        SpyPhase::TagCrate => Step::Tag,
        SpyPhase::InstallTamper => Step::Fit,
        SpyPhase::Restock => Step::Restock,
        SpyPhase::TheftAttempt if op.tamper == TamperState::Armed => {
            if op.has_access(script) {
                Step::Open
            } else if op.mark_lost {
                Step::Lift
            } else if !op.mark_dosed {
                Step::Dose
            } else {
                Step::Listen
            }
        }
        SpyPhase::CarryingObjective => Step::Stash,
        SpyPhase::Shipping | SpyPhase::Stranded => Step::Hold,
        SpyPhase::Withdrawing if !op.identified() => Step::Leave,
        SpyPhase::TheftAttempt
        | SpyPhase::Cover
        | SpyPhase::Resolved
        | SpyPhase::LyingLow
        | SpyPhase::Withdrawing => return None,
    })
}

/// How long one wait by the crates lasts before it is reconsidered.
const HOLD_SECONDS: f32 = 5.0;
/// Stepping out through Cargo, once there.
const LEAVE_SECONDS: f32 = 1.0;
/// Above any routine ticket his cover job offers: the plot is why he is here.
/// In `Important`, so a casualty or an attack still wins.
const PLOT_APPEAL: f32 = 0.9;
/// Slack for the walk on top of the work.
const TRAVEL_ALLOWANCE: f32 = 90.0;
/// How close the mark must still be when a dose or listening action ends.
const MARK_RANGE: f32 = 3.0;
/// How close he must be to whoever he lifts the keycard from.
const LIFT_RANGE: f32 = 2.0;

type Residents<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
    ),
    (With<StationResident>, Without<SpyOperative>),
>;

/// The mark, while he can work on them: on the station and on their feet.
fn the_mark(op: &SpyOperation, residents: &Residents) -> Option<(Entity, Vec3)> {
    let name = op.mark.as_ref()?;
    residents
        .iter()
        .find(|(_, member, ..)| &member.name == name)
        .filter(|(_, _, _, body, blood)| able(body, *blood))
        .map(|(entity, _, at, ..)| (entity, at.translation))
}

/// Whom he lifts a keycard from: the nearest of the Bridge crew other than
/// the mark, who is wary of him now; the mark only if there is nobody else.
fn lift_victim(op: &SpyOperation, residents: &Residents, here: Vec3) -> Option<(Entity, Vec3)> {
    let bridge: Vec<(Entity, Vec3, bool)> = residents
        .iter()
        .filter(|(_, member, ..)| member.role == "Bridge")
        .map(|(entity, member, at, ..)| {
            (
                entity,
                at.translation,
                op.mark.as_ref() == Some(&member.name),
            )
        })
        .collect();
    let nearest = |mark: bool| {
        bridge
            .iter()
            .filter(|(_, _, is_mark)| *is_mark == mark)
            .min_by(|a, b| a.1.distance(here).total_cmp(&b.1.distance(here)))
            .map(|(entity, at, _)| (*entity, *at))
    };
    nearest(false).or_else(|| nearest(true))
}

fn seconds(script: &super::SpyScript, step: Step, chemists: usize) -> f32 {
    let scale = pressure_scale(chemists);
    match step {
        Step::Tag => script.work.tag * scale,
        Step::Fit => script.work.install * scale,
        Step::Restock => script.work.restock * scale,
        Step::Open => script.work.theft * scale,
        Step::Dose => script.mark.dose_seconds,
        Step::Listen => 2.0,
        Step::Lift => script.mark.lift_seconds * scale,
        Step::Stash => script.work.stash * scale,
        Step::Hold => HOLD_SECONDS,
        Step::Leave => LEAVE_SECONDS,
    }
}

/// The floor at a site: where he stands to work it, never the fixture itself.
fn standing_point(site: Vec3) -> Vec3 {
    Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z)
}

/// Offers the operative the step the plot needs next.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn offer_spy_acts(
    time: Res<Time>,
    script: Option<Res<Script>>,
    mut state: ResMut<SpyState>,
    spots: Res<CrisisSpots>,
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    leases: Res<crate::arc::director::PressureLeases>,
    sight: CovertSight,
    chemists: Query<(), With<Chemist>>,
    operatives: Query<
        (
            Entity,
            &Transform,
            &Body,
            Option<&Bloodstream>,
            &ControlOwner,
        ),
        (With<SpyOperative>, With<UtilityAgent>),
    >,
    residents: Residents,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let script = &script.0;
    let Ok((operative, transform, body, blood, owner)) = operatives.single() else {
        return;
    };
    if op.custody != OperativeCustody::Free
        || op.recovering > 0.0
        || *owner != ControlOwner::UtilityAction
        || !able(body, blood)
    {
        return;
    }
    let Some(mut step) = wanted(op, script) else {
        return;
    };
    let chemists = chemists.iter().count();
    if step == Step::Stash && !leases.room_for(op.campaign, chemists) {
        // Another arc's urgent phase has the station's attention: he waits
        // by the crates, cartridge in hand, until it has room.
        step = Step::Hold;
    }
    let here = transform.translation;
    let (target, site, victim, place) = match step {
        Step::Dose | Step::Listen | Step::Lift => {
            let person = if step != Step::Lift {
                the_mark(op, &residents)
            } else {
                lift_victim(op, &residents, here)
            };
            let Some((person, at)) = person else {
                return;
            };
            (
                ActionTarget::Entity(person),
                at,
                Some(person),
                "mark".to_string(),
            )
        }
        _ => {
            let Some(role) = step.site() else {
                return;
            };
            let Some(site) = script.site(&spots, role) else {
                return;
            };
            (
                ActionTarget::Point(standing_point(site)),
                site,
                None,
                format!("site.{role:?}"),
            )
        }
    };
    // Not in front of anyone he can see watching. Skipped, not scored low:
    // a cautious professional simply waits, and does his job meanwhile. But
    // a Bridge that is never empty would stall him for good, so past his
    // patience he does it anyway, in front of whoever is there.
    if step.covert()
        && op.covert_wait < script.covert_patience_seconds
        && sight.observed_except(operative, victim, here, site)
    {
        op.covert_wait += time.delta_secs();
        return;
    }
    let work = seconds(script, step, chemists);
    buffer.offer(
        UtilityOpportunity::new(
            operative,
            UtilityActionId::SpyAct,
            UtilityBucket::Important,
            step.key(op.campaign),
            Normalized::new(PLOT_APPEAL).expect("the authored appeal is normalized"),
        )
        .with_target(target)
        // Scoped to this operation: an operative secured mid-walk is despawned
        // holding his claim, and a later operation must not inherit it.
        .with_reservation(ReservationKey(format!("spy.{place}.{}", op.campaign.0)), 1)
        .with_timing(work, work + TRAVEL_ALLOWANCE),
    );
}

/// Whether a finished step is still one the plot can use.
fn still_wanted(op: &SpyOperation, script: &super::SpyScript, step: Step) -> bool {
    match step {
        Step::Hold => matches!(
            op.phase,
            SpyPhase::Shipping | SpyPhase::Stranded | SpyPhase::CarryingObjective
        ),
        Step::Stash => {
            wanted(op, script) == Some(step)
                && op.freight == CrateState::Tagged
                && op.cartridge == CartridgeCustody::Operative
        }
        _ => wanted(op, script) == Some(step),
    }
}

type Operatives<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
    ),
    With<SpyOperative>,
>;

/// Commits a finished step, or records why it fell through.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_spy_acts(
    mut commands: Commands,
    mut results: MessageReader<UtilityActionResolved>,
    mut consequences: MessageWriter<UtilityConsequenceResolved>,
    mut acknowledgements: ResMut<UtilityConsequenceLedger>,
    mut witnessed: MessageWriter<Stimulus>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    spots: Res<CrisisSpots>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut people: ParamSet<(
        CovertSight,
        Residents,
        Query<(&mut Body, &mut Bloodstream), (With<StationResident>, Without<SpyOperative>)>,
    )>,
    operatives: Operatives,
    devices: Query<(Entity, &SpyDevice)>,
    // One parameter, to stay inside Bevy's system-parameter limit.
    (leases, chemists): (
        Res<crate::arc::director::PressureLeases>,
        Query<Option<&crate::player::PlayerAccount>, With<Chemist>>,
    ),
    db: Res<crate::chem_data::ChemDb>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        results.clear();
        return;
    };
    let chemist_count = chemists.iter().count();
    let script = &script.0;
    for result in results
        .read()
        .filter(|result| result.key.action == UtilityActionId::SpyAct)
    {
        if acknowledgements.contains(result.claim) {
            continue;
        }
        let outcome = (|| {
            if result.result != ActionResult::Completed {
                return Outcome::Prevented(Failure::Execution(result.result));
            }
            let Some(step) = Step::of_key(result.key.target_key, op.campaign) else {
                return Outcome::Prevented(Failure::InvalidTarget);
            };
            if op.custody != OperativeCustody::Free || !still_wanted(op, script, step) {
                return Outcome::Prevented(Failure::Unauthorized);
            }
            // The stash starts the countdown, which waits its turn.
            if step == Step::Stash && !leases.room_for(op.campaign, chemist_count) {
                return Outcome::Prevented(Failure::Unauthorized);
            }
            let Ok((at, body, blood)) = operatives.get(result.agent) else {
                return Outcome::Prevented(Failure::InvalidTarget);
            };
            if !able(body, blood) {
                return Outcome::Prevented(Failure::Incapacitated);
            }
            let at = at.translation;
            // Where it was done, and to whom, for the steps done to a person.
            let (site, person) = match step {
                Step::Dose | Step::Listen | Step::Lift => {
                    let (person, reach) = if step != Step::Lift {
                        (the_mark(op, &people.p1()), MARK_RANGE)
                    } else {
                        (lift_victim(op, &people.p1(), at), LIFT_RANGE)
                    };
                    let Some((person, there)) = person else {
                        return Outcome::Prevented(Failure::InvalidTarget);
                    };
                    if there.distance(at) > reach {
                        return Outcome::Prevented(Failure::OutOfReach);
                    }
                    (there, Some(person))
                }
                _ => {
                    let Some(site) = step.site().and_then(|role| script.site(&spots, role)) else {
                        return Outcome::Prevented(Failure::InvalidTarget);
                    };
                    if !at_site(at, site) {
                        return Outcome::Prevented(Failure::OutOfReach);
                    }
                    (site, None)
                }
            };
            if step == Step::Dose {
                let sight = people.p0();
                if !sight.can_see(&sight.boxes(), at, site) {
                    return Outcome::Prevented(Failure::OutOfSight);
                }
                if !people
                    .p1()
                    .get(person.unwrap())
                    .is_ok_and(|(_, _, _, _, blood)| blood.is_some())
                {
                    return Outcome::Prevented(Failure::InvalidTarget);
                }
            }
            if step.covert()
                && op.covert_wait < script.covert_patience_seconds
                && people.p0().observed_except(result.agent, person, at, site)
            {
                // Called off at the last moment: the time he put in counts
                // towards losing patience, as waiting does.
                op.covert_wait += seconds(script, step, chemist_count);
                return Outcome::Prevented(Failure::Observed);
            }
            if step.covert() {
                // Done, seen or not: the next covert step waits afresh.
                op.covert_wait = 0.0;
            }

            // What he was seen handling, for anyone who saw. Interviews can
            // only ask about the exact thing a case is about, so the stimulus
            // names the fixture itself.
            let fixture = |kind: fn(&SpyDevice) -> bool| {
                devices
                    .iter()
                    .find(|(_, device)| kind(device))
                    .map(|(entity, _)| entity)
            };
            let handled = match step {
                Step::Tag | Step::Stash => fixture(|d| matches!(d, SpyDevice::Crate(_))),
                Step::Fit => fixture(|d| matches!(d, SpyDevice::Tamper(_))),
                // Dosing for the locker routine, or lifting what opens it, is
                // about the locker: what a Theft case will ask.
                Step::Open | Step::Dose | Step::Lift => {
                    fixture(|d| matches!(d, SpyDevice::Locker { .. }))
                }
                Step::Restock | Step::Hold | Step::Leave | Step::Listen => None,
            };
            if let Some(handled) = handled {
                witnessed.write(
                    Stimulus::new(StimulusKind::SuspiciousHandling, site)
                        .about(handled)
                        .by(result.agent)
                        // Setting a box down in Cargo is half-noticed at best;
                        // dosing carries a stronger handling signal.
                        .with_strength(match step {
                            _ if step.covert() => 0.8,
                            // Packing a cassette into freight is plain enough.
                            Step::Stash => 0.8,
                            Step::Dose => 0.6,
                            _ => 0.4,
                        }),
                );
            }

            match step {
                Step::Tag => {
                    op.freight = CrateState::Tagged;
                    op.phase = SpyPhase::InstallTamper;
                }
                Step::Fit => {
                    op.tamper = TamperState::Armed;
                    op.phase = SpyPhase::TheftAttempt;
                }
                Step::Restock => {
                    op.tamper = TamperState::None;
                    op.phase = SpyPhase::InstallTamper;
                }
                Step::Dose => {
                    let mut bodies = people.p2();
                    let Some(person) = person else {
                        return Outcome::Prevented(Failure::InvalidTarget);
                    };
                    let Ok((mut body, mut blood)) = bodies.get_mut(person) else {
                        return Outcome::Prevented(Failure::InvalidTarget);
                    };
                    super::dose::ingest(op, script, &mut body, &mut blood, &db);
                }
                Step::Lift => {
                    op.keycard = true;
                }
                Step::Open => {
                    op.cartridge = CartridgeCustody::Operative;
                    op.phase = SpyPhase::CarryingObjective;
                    if !op.pulled_out {
                        op.pulled_out = true;
                        let mut names: Vec<String> = chemists
                            .iter()
                            .flatten()
                            .map(|account| crate::player::display_name(account.0))
                            .collect();
                        names.sort();
                        let addressed = if names.is_empty() {
                            "Chemistry".to_string()
                        } else {
                            names.join(", ")
                        };
                        radio.push(
                            crate::radio::RadioEntry::new(
                                crate::radio::RadioChannel::Security,
                                script.lines.pulled_out.replace("{chemists}", &addressed),
                            )
                            .speaker("Warden Bex")
                            .urgent(),
                        );
                    }
                }
                Step::Hold => {}
                Step::Listen => {}
                Step::Stash => {
                    op.cartridge = CartridgeCustody::Crate;
                    op.freight = CrateState::Loaded;
                    op.dispatches_left = Some(script.freight_dispatches);
                    op.phase = SpyPhase::Shipping;
                }
                Step::Leave => {
                    if op.cartridge == CartridgeCustody::Operative {
                        // Never leaves with it: a withdrawal is giving up.
                        op.cartridge = CartridgeCustody::World;
                        spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
                    }
                    op.custody = OperativeCustody::Withdrawn;
                    op.phase = SpyPhase::Resolved;
                    commands.entity(result.agent).despawn();
                    if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                        crate::arc::finish_with_line(
                            arc,
                            spy,
                            ArcOutcome::StoppedUncaught,
                            &mut radio,
                            Some(&op.cover(script).fill(&script.lines.withdrawn)),
                        );
                    }
                }
            }
            Outcome::Applied
        })();
        let acknowledgement = result.consequence(outcome);
        if acknowledgements.record(acknowledgement) {
            consequences.write(acknowledgement);
        }
    }
}
