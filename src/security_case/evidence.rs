//! Physical trace assignments share the Security conversation, reports and saves.
use super::*;
use crate::{
    crew::{ErrandGoal, ErrandOutcome, ErrandResolved, StationResident},
    spy::{SpyDevice, SpyOperative, SpyPhase, SpyState},
    utility_ai::{ControlOwner, CurrentAction, LocomotionOwner, UtilityAgent},
};

#[derive(Resource, Deserialize)]
pub(super) struct EvidenceScript {
    clamp: Vec<Ingredient>,
    crate_swab: Vec<Ingredient>,
    pub(super) arrest_points: f32,
    pub(super) hold_seconds: f32,
    pub(super) wrong_arrest_penalty: i32,
    stores: Vec<Store>,
}
#[derive(Deserialize)]
struct Ingredient {
    reagent: String,
    units: i32,
    purity: f32,
}
#[derive(Deserialize)]
struct Store {
    reagent: String,
    source: String,
    suspect: String,
}
impl Default for EvidenceScript {
    fn default() -> Self {
        ron::from_str(include_str!(
            "../../assets/data/station.security-evidence.ron"
        ))
        .expect("valid authored Security evidence")
    }
}
impl EvidenceScript {
    pub(super) fn suspect<'a>(
        &'a self,
        finding: &TraceFinding,
        operative: &'a str,
    ) -> Option<&'a str> {
        let store = self.stores.iter().find(|s| {
            finding.reagent.as_ref().map_or_else(
                || finding.source.as_ref() == Some(&s.source),
                |key| key == &s.reagent,
            )
        })?;
        (finding.confidence.is_finite() && finding.confidence > 0.0).then_some(
            if store.suspect == "$operative" {
                operative
            } else {
                &store.suspect
            },
        )
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceCase {
    pub id: u64,
    pub campaign: crate::arc::CampaignId,
    pub sample: u64,
    pub at: [f32; 3],
    pub collected: bool,
    pub delivered: bool,
    pub finding: Option<TraceFinding>,
    pub retry_left: f32,
    #[serde(default)]
    pub next_revision: u64,
    #[serde(default)]
    pub kind: TraceKind,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum TraceKind {
    #[default]
    Clamp,
    Blood {
        resident: String,
        known_intake: Vec<String>,
    },
    Crate,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceFinding {
    pub report: u64,
    pub scanned_at: f64,
    pub compound: Option<String>,
    pub source: Option<String>,
    pub confidence: f32,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub reagent: Option<String>,
}
impl TraceCase {
    /// What the officer at the counter says, handing the lab this sample.
    pub(super) fn plea(&self) -> String {
        match &self.kind {
            TraceKind::Clamp => "This swab came off the clamp on the Bridge. Find out what was on it and give me the vial back with its report.".into(),
            TraceKind::Crate => "This swab's off the flagged Cargo crate. Identify the residue and give me the vial back with its report.".into(),
            TraceKind::Blood { resident, known_intake } => format!("{resident} reported feeling strangely giddy. They knowingly took {}. That's their blood at the draw. Find out what they were drugged with and give me the vial back with its report.", known_intake.join(" and ")),
        }
    }

    pub(super) fn name(&self) -> &str {
        match self.kind {
            TraceKind::Clamp => "Clamp",
            TraceKind::Blood { .. } => "Blood",
            TraceKind::Crate => "Crate",
        }
    }
    pub(super) fn menu(&self, target: Entity) -> CaseConversationOpened {
        let finding = self.finding.as_ref().map_or_else(
            || "No laboratory finding recorded yet.".into(),
            TraceFinding::text,
        );
        let instructions = match &self.kind {
            TraceKind::Clamp => "Identify what was on the Bridge clamp.".into(),
            TraceKind::Crate => "Identify the residue on the flagged Cargo crate.".into(),
            TraceKind::Blood { resident, known_intake } => format!("Find out what {resident} was drugged by. They say they knowingly took {}. This vial is a snapshot at the actual draw; a late draw may contain little or no drug.", known_intake.join(" and ")),
        };
        CaseConversationOpened {
            target,
            case: self.id,
            title: BEX.into(),
            text: format!("{} trace {:016X}\nSample {:016X}\n\n{instructions} Analyze the sample, separate a compound with HPLC, then hand the vial back with its printed analyzer report. Stores records will help us interpret the result.\n\n{finding}\n\nEach new analysis replaces this trace's previous finding. A single trace does not authorize an arrest.", self.name(), self.id, self.sample),
            stage: Stage::Custody,
            actions: vec![(CaseAction::PresentReport, format!("Present {} sample report", self.name().to_lowercase()))],
        }
    }
}
impl TraceFinding {
    pub(super) fn text(&self) -> String {
        let strength = match self.confidence {
            n if n >= 90.0 => "Very clean result",
            n if n >= 70.0 => "Solid result",
            n if n > 0.0 => "I'd want a cleaner or larger isolate",
            _ => "No attributable result",
        };
        format!(
            "Bex: {strength}. Confidence: {:.0}/100.\n{}",
            self.confidence,
            self.source.as_ref().map_or_else(
                || "Stores records do not connect this result to anyone.".into(),
                |source| format!(
                    "{} points toward {source}. This is a lead, not an identification.",
                    self.compound.as_deref().unwrap_or("The compound")
                )
            )
        )
    }
}

pub(super) fn review_links(response: &mut CaseConversationOpened, state: &SecurityCaseState) {
    for trace in state
        .traces
        .iter()
        .filter(|t| t.delivered && t.id != response.case)
    {
        let action = match trace.kind {
            TraceKind::Clamp => CaseAction::ReviewTrace,
            TraceKind::Blood { .. } => CaseAction::ReviewBlood,
            TraceKind::Crate => CaseAction::ReviewCrate,
        };
        if !response.actions.iter().any(|(a, _)| *a == action) {
            response.actions.push((
                action,
                format!("Review {} trace", trace.name().to_lowercase()),
            ));
        }
    }
}

pub(super) fn swab(script: &EvidenceScript, db: &ChemDb) -> Container {
    mixture(&script.clamp, db)
}

fn mixture(parts: &[Ingredient], db: &ChemDb) -> Container {
    let mut vial = Container::new(ContainerKind::Bottle);
    for part in parts {
        let _ = vial.solution.add_profiled(
            db.reagent(&part.reagent),
            Units::whole(part.units),
            part.purity,
            7.0,
        );
    }
    vial
}

/// Copy the chemical compartment at the draw, never stomach contents or a
/// reconstructed recipe. A full vial is a proportional aliquot of larger blood.
fn blood_sample(blood: &Bloodstream) -> Container {
    let mut vial = Container::new(ContainerKind::Bottle);
    let mut snapshot = blood.0.blood.clone();
    snapshot.transfer_to(&mut vial.solution, ContainerKind::Bottle.capacity());
    vial
}

/// Confidence belongs to a trace, never to the number of printed copies.
pub(super) fn finding(report: &AnalysisReport, script: &EvidenceScript) -> TraceFinding {
    let total: i64 = report
        .chemicals
        .iter()
        .map(|c| i64::from(c.amount_raw.max(0)))
        .sum();
    let dominant = report
        .chemicals
        .iter()
        .filter(|c| c.amount_raw > 0)
        .max_by_key(|c| c.amount_raw);
    let dominant = dominant.filter(|c| {
        report
            .chemicals
            .iter()
            .filter(|other| other.amount_raw == c.amount_raw)
            .count()
            == 1
    });
    let source = dominant.and_then(|c| script.stores.iter().find(|s| s.reagent == c.key));
    let confidence = dominant.filter(|_| source.is_some()).map_or(0.0, |c| {
        let recovered = (Units::from_raw(c.amount_raw).as_f32() / 1.0).clamp(0.0, 1.0);
        100.0 * c.amount_raw as f32 / total as f32 * c.purity.clamp(0.0, 1.0) * recovered
    });
    TraceFinding {
        report: report.id,
        scanned_at: report.scanned_at,
        revision: report.revision,
        reagent: dominant.map(|c| c.key.clone()),
        compound: dominant.map(|c| c.name.clone()),
        source: source.map(|s| s.source.clone()),
        confidence,
    }
}

pub(super) fn present(
    trace: &mut TraceCase,
    player: Entity,
    target: Entity,
    papers: &Query<(&AnalysisReport, &InventorySlot)>,
    script: &EvidenceScript,
) -> CaseConversationOpened {
    let newest = papers
        .iter()
        .filter(|(r, slot)| {
            slot.owner == player && r.case == Some(trace.id) && r.sample == trace.sample
        })
        .max_by(|a, b| {
            a.0.revision
                .cmp(&b.0.revision)
                .then(a.0.scanned_at.total_cmp(&b.0.scanned_at))
                .then(a.0.id.cmp(&b.0.id))
        })
        .map(|(r, _)| r);
    let Some(report) = newest else {
        let mut response = trace.menu(target);
        response.text = format!("Bex: Bring a printed analyzer report for this {} sample in your inventory. A label or another sample's report is not evidence.\n\n", trace.name().to_lowercase()) + &response.text;
        return response;
    };
    record(trace, report, script);
    trace.menu(target)
}

/// Files `report` against this trace unless what is on file is newer: a later
/// revision, then a later scan, then a later print wins. Returns what Bex
/// makes of the trace now.
pub(super) fn record(
    trace: &mut TraceCase,
    report: &AnalysisReport,
    script: &EvidenceScript,
) -> String {
    if trace.finding.as_ref().is_none_or(|old| {
        report.revision > old.revision
            || (report.revision == old.revision
                && (report.scanned_at > old.scanned_at
                    || (report.scanned_at == old.scanned_at && report.id > old.report)))
    }) {
        trace.finding = Some(finding(report, script));
    }
    trace
        .finding
        .as_ref()
        .map_or_else(String::new, TraceFinding::text)
}

#[derive(Clone, Copy)]
enum Leg {
    Collect,
    Recover,
    Deliver,
}
#[derive(Component)]
pub(super) struct Collector {
    case: u64,
    leg: Leg,
    vial: Option<Entity>,
}

type Officers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Body,
        &'static Bloodstream,
        Option<&'static CurrentAction>,
        &'static mut ControlOwner,
        &'static mut LocomotionOwner,
    ),
    (
        With<StationResident>,
        With<UtilityAgent>,
        Without<SpyOperative>,
        Without<NpcCommitment>,
    ),
>;

#[derive(SystemParam)]
pub(super) struct CollectionWorld<'w, 's> {
    spy: Res<'w, SpyState>,
    nav: Res<'w, crate::nav::NavGraph>,
    devices: Query<'w, 's, (&'static SpyDevice, &'static Transform)>,
    officers: Officers<'w, 's>,
    walking: Query<'w, 's, &'static Collector>,
    residents:
        Query<'w, 's, (Entity, &'static CrewMember, &'static Transform), With<StationResident>>,
    samples: Query<
        'w,
        's,
        (
            &'static CaseSample,
            &'static SampleId,
            Entity,
            &'static Transform,
            Option<&'static InventorySlot>,
            (Has<InSlot>, Has<InSlotB>, Has<InSlotC>, Has<Stored>),
        ),
    >,
}

pub(super) fn collect(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<SecurityCaseState>,
    mut world: CollectionWorld,
) {
    if let Some(op) =
        world.spy.0.as_ref().filter(|op| {
            op.phase != SpyPhase::Resolved && (op.tamper_reported || op.case.clamp_read)
        })
    {
        if !state
            .traces
            .iter()
            .any(|t| t.campaign == op.campaign && t.kind == TraceKind::Clamp)
        {
            if let Some((_, at)) = world
                .devices
                .iter()
                .find(|(d, _)| matches!(d, SpyDevice::Tamper(_)))
            {
                let goal = world.nav.standable_goal(at.translation);
                state.traces.push(TraceCase {
                    id: rand::random(),
                    campaign: op.campaign,
                    sample: rand::random(),
                    at: goal.to_array(),
                    collected: false,
                    delivered: false,
                    finding: None,
                    retry_left: 0.0,
                    next_revision: 0,
                    kind: TraceKind::Clamp,
                });
            }
        }
    }
    if let Some(op) = world.spy.0.as_ref().filter(|op| op.blood_reported) {
        if !state
            .traces
            .iter()
            .any(|t| t.campaign == op.campaign && matches!(t.kind, TraceKind::Blood { .. }))
        {
            if let Some((_, member, at)) = world
                .residents
                .iter()
                .find(|(_, m, _)| Some(&m.name) == op.mark.as_ref())
            {
                state.traces.push(TraceCase {
                    id: rand::random(),
                    campaign: op.campaign,
                    sample: rand::random(),
                    at: at.translation.to_array(),
                    collected: false,
                    delivered: false,
                    finding: None,
                    retry_left: 0.0,
                    next_revision: 0,
                    kind: TraceKind::Blood {
                        resident: member.name.clone(),
                        known_intake: op.known_intake.clone(),
                    },
                });
            }
        }
    }
    if let Some(op) = world.spy.0.as_ref().filter(|op| {
        op.case.crate_read
            || op.crate_noticed
            || (op.case.clamp_read
                && matches!(
                    op.freight,
                    crate::spy::CrateState::Tagged | crate::spy::CrateState::Loaded
                ))
    }) {
        if !state
            .traces
            .iter()
            .any(|t| t.campaign == op.campaign && t.kind == TraceKind::Crate)
        {
            if let Some((_, at)) = world
                .devices
                .iter()
                .find(|(d, _)| matches!(d, SpyDevice::Crate(_)))
            {
                state.traces.push(TraceCase {
                    id: rand::random(),
                    campaign: op.campaign,
                    sample: rand::random(),
                    at: world.nav.standable_goal(at.translation).to_array(),
                    collected: false,
                    delivered: false,
                    finding: None,
                    retry_left: 0.0,
                    next_revision: 0,
                    kind: TraceKind::Crate,
                });
            }
        }
    }
    for trace in state.traces.iter_mut().filter(|t| !t.delivered) {
        // Saves retain the actual vial at its last world position. Recover it;
        // never make a second sample if the original has been lost or emptied.
        let vial = world
            .samples
            .iter()
            .find(|(case, sample, ..)| case.0 == trace.id && sample.0 == trace.sample);
        if vial.is_some_and(|(_, _, _, _, inventory, machine)| {
            inventory.is_some() || machine_bound(machine)
        }) {
            trace.delivered = true;
            continue;
        }
        if world.walking.iter().any(|c| c.case == trace.id) {
            continue;
        }
        trace.retry_left = (trace.retry_left - time.delta_secs()).max(0.0);
        if trace.retry_left > 0.0 {
            continue;
        }
        let (leg, at, vial) = if trace.collected {
            let Some((_, _, entity, at, ..)) = vial else {
                continue;
            };
            (Leg::Recover, at.translation, Some(entity))
        } else {
            (Leg::Collect, Vec3::from_array(trace.at), None)
        };
        let target = if matches!(leg, Leg::Collect) {
            match &trace.kind {
                TraceKind::Blood { resident, .. } => {
                    let Some((entity, _, at)) =
                        world.residents.iter().find(|(_, m, _)| &m.name == resident)
                    else {
                        continue;
                    };
                    Some((entity, at.translation))
                }
                TraceKind::Clamp | TraceKind::Crate => None,
            }
        } else {
            None
        };
        let goal = world.nav.standable_goal(target.map_or(at, |(_, at)| at));
        let officer = world
            .officers
            .iter_mut()
            .filter(|(_, member, _, body, blood, action, owner, _)| {
                member.role == "Security"
                    && member.name != BEX
                    && !body.0.collapsed
                    && !blood.0.incapacitated()
                    && **owner == ControlOwner::UtilityAction
                    && !action
                        .is_some_and(|a| a.bucket == crate::utility_ai::UtilityBucket::Emergency)
            })
            .min_by(|a, b| {
                a.2.translation
                    .distance(goal)
                    .total_cmp(&b.2.translation.distance(goal))
            });
        let Some((entity, _, _, _, _, action, mut owner, mut locomotion)) = officer else {
            trace.retry_left = 10.0;
            continue;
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
            continue;
        }
        crate::crew::send_on_errand(
            &mut commands,
            entity,
            target.map_or(
                ErrandGoal::Point(goal.with_y(crate::crew::BODY_OFFSET)),
                |(entity, _)| ErrandGoal::Target(entity),
            ),
        );
        commands.entity(entity).insert(Collector {
            case: trace.id,
            leg,
            vial,
        });
        trace.retry_left = 10.0;
    }
}

#[derive(SystemParam)]
pub(super) struct Arrivals<'w, 's> {
    db: Res<'w, ChemDb>,
    script: Res<'w, EvidenceScript>,
    stations: Res<'w, crate::lab::DeliveryStations>,
    nav: Res<'w, crate::nav::NavGraph>,
    solids: Query<'w, 's, (&'static Transform, &'static crate::lab::Solid), Without<CaseSample>>,
    residents: Query<
        'w,
        's,
        (
            &'static CrewMember,
            &'static Transform,
            &'static Body,
            &'static Bloodstream,
        ),
        (With<StationResident>, Without<CaseSample>),
    >,
    collectors: Query<
        'w,
        's,
        (
            &'static mut Collector,
            &'static CrewMember,
            &'static Transform,
            &'static mut ControlOwner,
            &'static mut LocomotionOwner,
        ),
    >,
    samples: Query<
        'w,
        's,
        (
            Entity,
            &'static CaseSample,
            &'static SampleId,
            &'static mut Transform,
            Option<&'static InventorySlot>,
            (Has<InSlot>, Has<InSlotB>, Has<InSlotC>, Has<Stored>),
        ),
        Without<Collector>,
    >,
}
pub(super) fn arrivals(
    mut commands: Commands,
    mut done: MessageReader<ErrandResolved>,
    mut state: ResMut<SecurityCaseState>,
    mut world: Arrivals,
    mut radio: ResMut<RadioLog>,
) {
    for event in done.read() {
        let Ok((mut collector, member, at, mut owner, mut locomotion)) =
            world.collectors.get_mut(event.walker)
        else {
            continue;
        };
        let trace = state.traces.iter_mut().find(|t| t.id == collector.case);
        if let Some(trace) =
            trace.filter(|t| !t.delivered && event.outcome == ErrandOutcome::Arrived)
        {
            if !matches!(collector.leg, Leg::Deliver) {
                let station = world.stations.station(crate::lab::DeliveryLane::Public);
                let goal = world.nav.standable_goal(station.queue_position(0.0));
                if world.nav.path(at.translation, goal).is_some() {
                    if matches!(collector.leg, Leg::Collect) && !trace.collected {
                        let contents = match &trace.kind {
                            TraceKind::Clamp => Some(swab(&world.script, &world.db)),
                            TraceKind::Crate => Some(mixture(&world.script.crate_swab, &world.db)),
                            TraceKind::Blood { resident, .. } => world
                                .residents
                                .iter()
                                .find(|(m, _, _, _)| &m.name == resident)
                                .filter(|(_, there, body, blood)| {
                                    there.translation.distance(at.translation) <= 2.0
                                        && !body.0.collapsed
                                        && !blood.0.incapacitated()
                                })
                                .map(|(_, _, _, blood)| blood_sample(blood)),
                        };
                        let Some(contents) = contents else {
                            // A moving or unconscious patient needs another real visit.
                            commands.entity(event.walker).remove::<Collector>();
                            if crate::utility_ai::try_handoff(
                                &mut owner,
                                ControlOwner::ScriptedErrand,
                                ControlOwner::UtilityAction,
                            )
                            .is_ok()
                            {
                                *locomotion = LocomotionOwner::None;
                            }
                            trace.retry_left = 10.0;
                            continue;
                        };
                        let vial = crate::containers::spawn_container(
                            &mut commands,
                            ContainerKind::Bottle,
                            at.translation + Vec3::Y * 0.4,
                        );
                        commands.entity(vial).insert((
                            contents,
                            CaseSample(trace.id),
                            SampleId(trace.sample),
                            crate::labels::Label(format!(
                                "{} sample — case {:016X}",
                                trace.name(),
                                trace.id
                            )),
                        ));
                        collector.vial = Some(vial);
                        trace.collected = true;
                    }
                    collector.leg = Leg::Deliver;
                    crate::crew::send_on_errand(
                        &mut commands,
                        event.walker,
                        ErrandGoal::Point(goal.with_y(crate::crew::BODY_OFFSET)),
                    );
                    continue;
                }
            } else if let Some(vial) = collector.vial {
                if let Ok((_, _, _, mut vial_at, inventory, machine)) = world.samples.get_mut(vial)
                {
                    if inventory.is_none() && !machine_bound(machine) {
                        // The existing counter is the handover surface.
                        let drop = world
                            .stations
                            .station(crate::lab::DeliveryLane::Public)
                            .drop_position(1.7);
                        let solids: Vec<_> = world
                            .solids
                            .iter()
                            .map(|(at, s)| (at.translation, s.half_extents))
                            .collect();
                        vial_at.translation =
                            crate::lab::resting_place(drop, at.translation, &solids)
                                + Vec3::Y * 0.08;
                    }
                    trace.delivered = true;
                    // The ask itself comes from the counter, like any order
                    // (`utility_ai::security_asks`).
                    let task = format!(
                        "Chemistry, {} sample on your counter. Someone will be at the window for it.",
                        trace.name().to_lowercase()
                    );
                    say(&mut commands, &mut radio, event.walker, &member.name, &task);
                }
            }
        }
        commands.entity(event.walker).remove::<Collector>();
        if crate::utility_ai::try_handoff(
            &mut owner,
            ControlOwner::ScriptedErrand,
            ControlOwner::UtilityAction,
        )
        .is_ok()
        {
            *locomotion = LocomotionOwner::None;
        }
    }
}

pub(super) fn carry(mut world: Arrivals) {
    for (collector, _, at, ..) in &world.collectors {
        if !matches!(collector.leg, Leg::Deliver) {
            continue;
        }
        if let Some(vial) = collector.vial {
            if let Ok((_, _, _, mut vial_at, inventory, machine)) = world.samples.get_mut(vial) {
                if inventory.is_none() && !machine_bound(machine) {
                    vial_at.translation = at.translation + *at.forward() * 0.35 + Vec3::Y * 0.4;
                }
            }
        }
    }
}

pub(super) fn recover_collectors(
    mut commands: Commands,
    mut walkers: Query<
        (Entity, &mut ControlOwner, &mut LocomotionOwner),
        (With<Collector>, Without<crate::crew::Errand>),
    >,
) {
    for (entity, mut owner, mut locomotion) in &mut walkers {
        if *owner == ControlOwner::Incapacitated {
            continue;
        }
        commands.entity(entity).remove::<Collector>();
        if crate::utility_ai::try_handoff(
            &mut owner,
            ControlOwner::ScriptedErrand,
            ControlOwner::UtilityAction,
        )
        .is_ok()
        {
            *locomotion = LocomotionOwner::None;
        }
    }
}

fn machine_bound(slots: (bool, bool, bool, bool)) -> bool {
    slots.0 || slots.1 || slots.2 || slots.3
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn searched_crate_produces_one_physical_authored_swab() {
        let (mut app, _) = app();
        let at = app
            .world_mut()
            .query::<&Transform>()
            .iter(app.world())
            .next()
            .unwrap()
            .translation;
        {
            let mut spy = app.world_mut().resource_mut::<SpyState>();
            let op = spy.0.as_mut().unwrap();
            op.tamper_reported = false;
            op.case.crate_read = true;
        }
        app.world_mut().spawn((
            SpyDevice::Crate(crate::spy::CrateState::Searched),
            Transform::from_translation(at),
        ));
        until_collected(&mut app);
        until_delivered(&mut app);
        let state = app.world().resource::<SecurityCaseState>();
        assert_eq!(state.traces.len(), 1);
        assert_eq!(state.traces[0].kind, TraceKind::Crate);
        let identity = (state.traces[0].id, state.traces[0].sample);
        let db = app.world().resource::<ChemDb>();
        let vial = app
            .world()
            .iter_entities()
            .find_map(|e| e.get::<Container>())
            .unwrap();
        assert_eq!(vial.solution.total_volume(), Units::whole(10));
        assert_eq!(
            vial.solution.volume_of(db.reagent("space_lube")),
            Units::whole(4)
        );
        assert_eq!(
            vial.solution.volume_of(db.reagent("space_cleaner")),
            Units::whole(3)
        );
        assert_eq!(vial.solution.volume_of(db.reagent("oil")), Units::whole(3));
        for _ in 0..4 {
            tick(&mut app, 1.0);
        }
        let state = app.world().resource::<SecurityCaseState>();
        assert_eq!(state.traces.len(), 1);
        assert_eq!((state.traces[0].id, state.traces[0].sample), identity);
    }

    fn app() -> (App, Entity) {
        let mut areas = crate::lab::WalkableAreas::from_floor_plan();
        // The legacy lab has five rooms; add a connected station room for
        // the real errand navigation test, rather than a direct-walk fallback.
        areas.push(
            crate::lab::Bounds {
                min_x: 0.5,
                max_x: 7.5,
                min_z: 6.0,
                max_z: 20.0,
            },
            Some("Bridge".into()),
        );
        let bridge = areas
            .regions()
            .iter()
            .find(|r| r.room.as_deref() == Some("Bridge"))
            .unwrap()
            .bounds
            .center()
            .with_y(crate::crew::BODY_OFFSET);
        let mut app = App::new();
        let op = ron::from_str("(campaign:(9),phase:InstallTamper,begin_in:0.0,tamper_stock:2,disruption_stock:1,tamper:Armed,freight:None,cartridge:Locker,exposed:false,custody:Free,operative_at:None,tamper_reported:true,crate_noticed:false)").unwrap();
        app.insert_resource(SpyState(Some(op)))
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .insert_resource(super::super::tests::db())
            .init_resource::<SecurityCaseState>()
            .init_resource::<crate::lab::DeliveryStations>()
            .init_resource::<EvidenceScript>()
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .add_message::<ErrandResolved>()
            .add_systems(
                Update,
                (
                    crate::crew::run_errands,
                    collect,
                    arrivals,
                    carry,
                    recover_collectors,
                )
                    .chain(),
            );
        app.world_mut().spawn((
            SpyDevice::Tamper(crate::spy::TamperState::Armed),
            Transform::from_translation(bridge),
        ));
        let officer = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Officer Reyes".into(),
                    role: "Security".into(),
                },
                StationResident,
                Body::default(),
                Bloodstream::default(),
                crate::utility_ai::UtilityControlBundle::new(UtilityAgent::new(99, 0)),
                Transform::from_translation(bridge + Vec3::X * 2.0),
            ))
            .id();
        (app, officer)
    }
    fn tick(app: &mut App, dt: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(dt));
        app.update();
    }
    fn until_collected(app: &mut App) {
        for _ in 0..50 {
            tick(app, 0.2);
            if app
                .world()
                .resource::<SecurityCaseState>()
                .traces
                .first()
                .is_some_and(|t| t.collected)
            {
                return;
            }
        }
        panic!("officer did not collect the swab");
    }
    fn until_delivered(app: &mut App) {
        for _ in 0..500 {
            tick(app, 0.2);
            if app.world().resource::<SecurityCaseState>().traces[0].delivered {
                return;
            }
        }
        panic!("officer did not deliver the swab");
    }

    #[test]
    fn reported_clamp_is_collected_and_delivered_by_one_real_officer() {
        let (mut app, officer) = app();
        tick(&mut app, 0.1);
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].collected);
        assert_eq!(
            app.world().get::<ControlOwner>(officer),
            Some(&ControlOwner::ScriptedErrand)
        );
        until_collected(&mut app);
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].delivered);
        let mut samples = app
            .world_mut()
            .query::<(&Container, &CaseSample, &SampleId)>();
        let (vial, case, sample) = samples.single(app.world()).unwrap();
        assert_eq!(vial.solution.total_volume(), Units::whole(10));
        let trace = &app.world().resource::<SecurityCaseState>().traces[0];
        assert_eq!((case.0, sample.0), (trace.id, trace.sample));
        until_delivered(&mut app);
        assert_eq!(
            app.world().get::<ControlOwner>(officer),
            Some(&ControlOwner::UtilityAction)
        );
        assert!(app.world().get::<Collector>(officer).is_none());
        assert!(app.world().get::<crate::crew::Errand>(officer).is_none());
        // A new clamp report in the same operation must not mint a second
        // independent trace or let the arrest score count the same source twice.
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .tamper_reported = false;
        tick(&mut app, 1.0);
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .tamper_reported = true;
        for _ in 0..20 {
            tick(&mut app, 1.0);
        }
        assert_eq!(app.world().resource::<SecurityCaseState>().traces.len(), 1);
        assert_eq!(samples.iter(app.world()).count(), 1);
        assert_eq!(
            app.world()
                .resource::<RadioLog>()
                .entries
                .iter()
                .filter(|e| e.text.contains("sample on your counter"))
                .count(),
            1
        );
    }

    #[test]
    fn an_unreported_clamp_or_busy_security_never_mints_a_remote_vial() {
        let (mut app, officer) = app();
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .tamper_reported = false;
        tick(&mut app, 1.0);
        assert!(app
            .world()
            .resource::<SecurityCaseState>()
            .traces
            .is_empty());
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .tamper_reported = true;
        *app.world_mut().get_mut::<ControlOwner>(officer).unwrap() = ControlOwner::Pursuit;
        tick(&mut app, 1.0);
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].collected);
        assert!(app.world().get::<Collector>(officer).is_none());
        assert_eq!(
            app.world_mut()
                .query::<&CaseSample>()
                .iter(app.world())
                .count(),
            0
        );
    }

    #[test]
    fn incapacitated_courier_pauses_and_saved_inflight_vial_is_recovered_once() {
        let (mut app, officer) = app();
        until_collected(&mut app);
        app.world_mut()
            .get_mut::<Body>(officer)
            .unwrap()
            .0
            .collapsed = true;
        let stopped = app.world().get::<Transform>(officer).unwrap().translation;
        for _ in 0..20 {
            tick(&mut app, 1.0);
        }
        assert_eq!(
            app.world().get::<Transform>(officer).unwrap().translation,
            stopped
        );
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].delivered);
        let state = app.world().resource::<SecurityCaseState>();
        let loaded = ron::from_str::<SecurityCaseState>(&ron::to_string(state).unwrap()).unwrap();
        app.insert_resource(loaded);
        app.world_mut()
            .entity_mut(officer)
            .remove::<(Collector, crate::crew::Errand)>();
        *app.world_mut().get_mut::<ControlOwner>(officer).unwrap() = ControlOwner::UtilityAction;
        app.world_mut()
            .get_mut::<Body>(officer)
            .unwrap()
            .0
            .collapsed = false;
        until_delivered(&mut app);
        assert_eq!(
            app.world_mut()
                .query::<&CaseSample>()
                .iter(app.world())
                .count(),
            1
        );
    }

    #[test]
    fn lost_collected_vial_is_not_recreated_and_stale_collector_releases_control() {
        let (mut app, officer) = app();
        until_collected(&mut app);
        let vial = app.world().get::<Collector>(officer).unwrap().vial.unwrap();
        app.world_mut().despawn(vial);
        app.world_mut()
            .entity_mut(officer)
            .remove::<crate::crew::Errand>();
        tick(&mut app, 1.0);
        assert!(app.world().get::<Collector>(officer).is_none());
        assert_eq!(
            app.world().get::<ControlOwner>(officer),
            Some(&ControlOwner::UtilityAction)
        );
        for _ in 0..20 {
            tick(&mut app, 1.0);
        }
        assert_eq!(
            app.world_mut()
                .query::<&CaseSample>()
                .iter(app.world())
                .count(),
            0
        );
        assert!(app.world().resource::<SecurityCaseState>().traces[0].collected);
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].delivered);
    }

    fn blood_app() -> (App, Entity, Entity) {
        let (mut app, officer) = app();
        let bridge = app.world().get::<Transform>(officer).unwrap().translation - Vec3::X * 2.0;
        {
            let mut spy = app.world_mut().resource_mut::<SpyState>();
            let op = spy.0.as_mut().unwrap();
            op.tamper_reported = false;
            op.mark = Some("Yeoman Sissel".into());
            op.mark_dosed = true;
            op.blood_reported = true;
            op.known_intake = vec![
                "a drink from Service (Ethanol)".into(),
                "my usual Kelotane from Medical".into(),
            ];
        }
        let mut blood = Bloodstream::default();
        let db = app.world().resource::<ChemDb>();
        for (key, amount, purity) in [
            ("space_drugs", 5, 0.8),
            ("ethanol", 3, 1.0),
            ("kelotane", 2, 0.9),
        ] {
            let _ = blood
                .0
                .blood
                .add_profiled(db.reagent(key), Units::whole(amount), purity, 6.5);
        }
        // A swallowed reagent still in the stomach must not appear in the draw.
        let _ = blood.0.stomach.add(db.reagent("water"), Units::whole(8));
        let mark = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Yeoman Sissel".into(),
                    role: "Bridge".into(),
                },
                StationResident,
                Body::default(),
                blood,
                Transform::from_translation(bridge),
            ))
            .id();
        (app, officer, mark)
    }

    #[test]
    fn blood_draw_copies_actual_arrival_chemistry_and_does_not_name_the_hidden_drug() {
        let (mut app, _, mark) = blood_app();
        let original = app
            .world()
            .get::<Bloodstream>(mark)
            .unwrap()
            .0
            .blood
            .clone();
        until_collected(&mut app);
        let db = app.world().resource::<ChemDb>();
        let drug = db.reagent("space_drugs");
        let water = db.reagent("water");
        let vial = app
            .world_mut()
            .query::<&Container>()
            .single(app.world())
            .unwrap();
        assert_eq!(vial.solution.volume_of(drug), Units::whole(5));
        assert_eq!(vial.solution.purity_of(drug), 0.8);
        assert!(vial.solution.volume_of(water).is_zero());
        assert_eq!(
            app.world().get::<Bloodstream>(mark).unwrap().0.blood,
            original
        );
        until_delivered(&mut app);
        let trace = &app.world().resource::<SecurityCaseState>().traces[0];
        assert!(matches!(trace.kind, TraceKind::Blood { .. }));
        let menu = trace.menu(mark);
        assert!(menu.text.contains("Kelotane"));
        assert!(!menu.text.contains("Space Drugs"));
        // What the officer asks at the counter.
        let task = trace.plea();
        assert!(task.contains("their blood at the draw"));
        assert!(!task.contains("Space Drugs"));
        assert_eq!(app.world().resource::<SecurityCaseState>().traces.len(), 1);
    }

    #[test]
    fn delayed_draw_can_miss_drug_and_delivered_snapshot_survives_later_metabolism() {
        let (mut app, _, mark) = blood_app();
        tick(&mut app, 0.1);
        assert!(!app.world().resource::<SecurityCaseState>().traces[0].collected);
        let drug = app.world().resource::<ChemDb>().reagent("space_drugs");
        app.world_mut()
            .get_mut::<Bloodstream>(mark)
            .unwrap()
            .0
            .blood
            .remove(drug, Units::whole(5));
        until_collected(&mut app);
        let snapshot = app
            .world_mut()
            .query::<&Container>()
            .single(app.world())
            .unwrap()
            .solution
            .clone();
        assert!(snapshot.volume_of(drug).is_zero());
        app.world_mut()
            .get_mut::<Bloodstream>(mark)
            .unwrap()
            .0
            .blood
            .clear();
        until_delivered(&mut app);
        let vial = app
            .world_mut()
            .query::<&Container>()
            .single(app.world())
            .unwrap();
        assert_eq!(vial.solution, snapshot);
        let report =
            AnalysisReport::measure(&snapshot, app.world().resource::<ChemDb>(), 0, 0.0, None);
        assert_eq!(
            finding(&report, &EvidenceScript::default())
                .source
                .as_deref(),
            Some("Service drinks supplies")
        );
    }

    #[test]
    fn blood_and_clamp_remain_distinct_saved_assignments() {
        let (mut app, _, _) = blood_app();
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .tamper_reported = true;
        tick(&mut app, 0.1);
        let state = app.world().resource::<SecurityCaseState>();
        assert_eq!(state.traces.len(), 2);
        assert_ne!(state.traces[0].sample, state.traces[1].sample);
        let loaded: SecurityCaseState = ron::from_str(&ron::to_string(state).unwrap()).unwrap();
        assert_eq!(*state, loaded);
        app.insert_resource(loaded);
        tick(&mut app, 0.1);
        assert_eq!(app.world().resource::<SecurityCaseState>().traces.len(), 2);
    }

    #[test]
    fn normal_metabolism_can_leave_a_genuinely_empty_late_draw() {
        let (mut app, _, mark) = blood_app();
        tick(&mut app, 0.1);
        app.world_mut().resource_scope(|world, db: Mut<ChemDb>| {
            let mut q = world.query::<(&mut Body, &mut Bloodstream)>();
            let (mut body, mut blood) = q.get_mut(world, mark).unwrap();
            for _ in 0..40 {
                chem_sim::metabolise(&mut body.0, &mut blood.0, &db.0);
            }
            assert!(blood.0.blood.is_empty());
        });
        until_collected(&mut app);
        let vial = app
            .world_mut()
            .query::<&Container>()
            .single(app.world())
            .unwrap();
        assert!(vial.solution.is_empty());
        let report = AnalysisReport::measure(
            &vial.solution,
            app.world().resource::<ChemDb>(),
            0,
            0.0,
            None,
        );
        let result = finding(&report, &EvidenceScript::default());
        assert_eq!(result.confidence, 0.0);
        assert!(result.source.is_none());
    }

    #[test]
    fn blood_collection_follows_the_mark_instead_of_drawing_at_the_old_position() {
        let (mut app, officer, mark) = blood_app();
        tick(&mut app, 0.1);
        let old = app.world().get::<Transform>(mark).unwrap().translation;
        app.world_mut()
            .get_mut::<Transform>(mark)
            .unwrap()
            .translation += Vec3::Z * 4.0;
        until_collected(&mut app);
        let there = app.world().get::<Transform>(mark).unwrap().translation;
        let here = app.world().get::<Transform>(officer).unwrap().translation;
        assert!(here.distance(there) <= 2.0);
        assert!(here.distance(old) > 2.0);
    }

    #[test]
    fn blood_delivery_recovers_the_same_snapshot_after_reload() {
        let (mut app, officer, _) = blood_app();
        until_collected(&mut app);
        let vial = app.world().get::<Collector>(officer).unwrap().vial.unwrap();
        let snapshot = app.world().get::<Container>(vial).unwrap().solution.clone();
        let loaded = ron::from_str::<SecurityCaseState>(
            &ron::to_string(app.world().resource::<SecurityCaseState>()).unwrap(),
        )
        .unwrap();
        app.insert_resource(loaded);
        app.world_mut()
            .entity_mut(officer)
            .remove::<(Collector, crate::crew::Errand)>();
        *app.world_mut().get_mut::<ControlOwner>(officer).unwrap() = ControlOwner::UtilityAction;
        until_delivered(&mut app);
        assert_eq!(
            app.world().get::<Container>(vial).unwrap().solution,
            snapshot
        );
        assert_eq!(
            app.world_mut()
                .query::<&CaseSample>()
                .iter(app.world())
                .count(),
            1
        );
    }
}
