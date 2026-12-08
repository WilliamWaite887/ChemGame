//! Immutable measurements on physical paper. Claims (Label) never enter a scan.
use crate::{
    chem_data::ChemDb,
    containers::{free_carry_slot, CarrySlot, Container, HeldBy, InSlot, InventorySlot},
    machines::{HplcReport, Machine, MachineKind},
    net::is_authority,
    AppState,
};
use bevy::{ecs::entity::MapEntities, prelude::*};
use bevy_replicon::prelude::*;
use chem_sim::Solution;
use serde::{Deserialize, Serialize};

#[cfg(debug_assertions)]
mod playtest;

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleId(pub u64);

/// Public paperwork for an accepted analysis request. Only the sample identity
/// and the confirmed return belong here. The report and case stay separate.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct AnalysisOrder {
    pub sequence: u64,
    pub sample: SampleId,
    pub returned: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasuredChemical {
    pub key: String,
    pub name: String,
    pub amount_raw: i32,
    pub purity: f32,
    pub ph: f32,
}

impl MeasuredChemical {
    pub(crate) fn reading(&self) -> String {
        format!(
            "{}   {}   {:.1}% purity   pH {:.2}",
            self.name,
            chem_sim::Units::from_raw(self.amount_raw),
            self.purity * 100.0,
            self.ph,
        )
    }

    pub(crate) fn effects(&self, db: Option<&ChemDb>) -> Vec<String> {
        let Some((db, id)) = db.and_then(|db| db.reagents.id_of(&self.key).map(|id| (db, id))) else {
            return vec!["Effect data unavailable".into()];
        };
        crate::chem_data::effect_text::report_effects(db, db.reagents.get(id))
    }
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnalysisReport {
    pub id: u64,
    pub sample: u64,
    pub scanned_at: f64,
    pub chemicals: Vec<MeasuredChemical>,
    pub ph: f32,
    pub temperature: f32,
    pub case: Option<u64>,
    /// Authority-issued trace revision, retained on reprints and across reloads.
    #[serde(default)]
    pub revision: u64,
    /// What the analyzer made of a found sample ([`SampleFindings`]), beyond
    /// its composition.
    #[serde(default)]
    pub findings: Option<String>,
}

/// On a sample someone found at an antagonist's work: what its analysis says
/// about it. Read by [`scan`]; host only, never replicated, saved with the item.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SampleFindings {
    pub antag: crate::arc::AntagId,
    pub text: String,
}

impl AnalysisReport {
    pub fn measure(
        solution: &Solution,
        db: &ChemDb,
        sample: u64,
        time: f64,
        case: Option<u64>,
    ) -> Self {
        Self {
            id: rand::random(),
            sample,
            scanned_at: time,
            chemicals: solution
                .iter()
                .map(|(r, q)| MeasuredChemical {
                    key: db.reagents.get(r).key.clone(),
                    name: db.reagents.get(r).name.clone(),
                    amount_raw: q.raw(),
                    purity: solution.purity_of(r),
                    ph: solution.reagent_ph(r),
                })
                .collect(),
            ph: solution.ph(),
            temperature: solution.temperature.0,
            case,
            revision: 0,
            findings: None,
        }
    }
    pub fn matches(&self, solution: &Solution, db: &ChemDb) -> bool {
        self.ph == solution.ph()
            && self.temperature == solution.temperature.0
            && self.chemicals.len() == solution.len()
            && solution.iter().zip(&self.chemicals).all(|((id, amount), chemical)| {
                let reagent = db.reagents.get(id);
                chemical.key == reagent.key
                    && chemical.name == reagent.name
                    && chemical.amount_raw == amount.raw()
                    && chemical.purity == solution.purity_of(id)
                    && chemical.ph == solution.reagent_ph(id)
            })
    }
    /// A staff-only proportional dose draw changes quantity, not composition.
    /// A clipped report can still certify the remainder's purity; dilution,
    /// replacement chemicals, quality changes or added volume invalidate it.
    pub(crate) fn certifies_remaining(&self, solution: &Solution, db: &ChemDb) -> bool {
        let original: i64 = self
            .chemicals
            .iter()
            .map(|chemical| chemical.amount_raw as i64)
            .sum();
        let remaining = solution.total_volume().raw() as i64;
        !solution.is_empty() && original > 0 && solution.iter().all(|(id, amount)| {
            self.chemicals.iter().find(|chemical| chemical.key == db.reagents.get(id).key)
                .is_some_and(|chemical| amount.raw() <= chemical.amount_raw
                    // Solution::split rounds each reagent to a fixed unit.
                    && (amount.raw() as i64 * original - chemical.amount_raw as i64 * remaining).abs() <= original
                    && (solution.purity_of(id) - chemical.purity).abs() <= 0.001
                    && (solution.reagent_ph(id) - chemical.ph).abs() <= 0.001)
        }) && self.chemicals.iter().all(|chemical|
            db.reagents.id_of(&chemical.key).is_some_and(|id| solution.volume_of(id).is_positive()))
    }

    pub fn read(&self, db: Option<&ChemDb>) -> String {
        let lines = self
            .chemicals
            .iter()
            .map(|c| {
                format!("{}\n{}", c.reading(), c.effects(db).join("\n"))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        format!(
            "STATION LABORATORY\nANALYSIS REPORT\n\nReport {:016X}\nSample {:016X}\nScan time {:.1}s{}\npH {:.2}   Temperature {:.1}K\n\nCOMPOSITION AT TIME OF SCAN\n\n{}{}",
            self.id,
            self.sample,
            self.scanned_at,
            self.case
                .map_or(String::new(), |id| format!("\nCase {id:016X}")),
            self.ph,
            self.temperature,
            lines,
            self.findings
                .as_ref()
                .map_or(String::new(), |findings| format!("\n\nFINDINGS\n{findings}")),
        )
    }
}

/// A printed report clipped to a bottle, so the two travel and are handed
/// over as one object. Clipping another replaces it; there is no unclip.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClippedReport(pub AnalysisReport);

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct AnalyzerSnapshot {
    #[entities]
    pub item: Entity,
    pub report: AnalysisReport,
}
#[derive(Component, Serialize, Deserialize)]
pub struct ReportOutput(#[entities] pub Entity);
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct PrintReportRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    pub report_id: u64,
}

pub struct AnalysisReportPlugin;
impl Plugin for AnalysisReportPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(debug_assertions)]
        if std::env::args().any(|arg| arg == "--analyzer-playtest") {
            playtest::install(app);
        }
        app.replicate::<SampleId>()
            .replicate::<AnalysisReport>()
            .replicate::<ClippedReport>()
            .replicate::<AnalyzerSnapshot>()
            .replicate::<ReportOutput>()
            .add_mapped_client_message::<PrintReportRequested>(Channel::Ordered)
            .add_observer(sample_unloaded)
            .add_observer(report_collected)
            .add_systems(
                Update,
                (
                    (
                        scan.after(crate::machines::handle_analyze)
                            .before(crate::machines::handle_purify),
                        print.after(crate::machines::handle_purify),
                        clear_output,
                        clip_report,
                    )
                        .chain()
                        .run_if(is_authority),
                    dress,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn scan(
    mut commands: Commands,
    db: Res<ChemDb>,
    time: Res<Time>,
    mut requests: MessageReader<FromClient<crate::machines::AnalyzeRequested>>,
    machines: Query<&Machine>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    bodies: Query<&crate::body::Body>,
    blood: Query<&crate::body::Bloodstream>,
    loaded: Query<(Entity, &InSlot)>,
    containers: Query<(
        &Container,
        Option<&SampleId>,
        Option<&crate::security_case::CaseSample>,
        Option<&SampleFindings>,
    )>,
    mut security: Option<ResMut<crate::security_case::SecurityCaseState>>,
) {
    let mut scanned = std::collections::HashSet::new();
    for request in requests.read() {
        if crate::machines::authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[MachineKind::Analyzer],
            &chemists,
            &bodies,
            &blood,
        )
        .is_none()
            || !scanned.insert(request.machine)
        {
            continue;
        }
        let Some(item) = crate::machines::slotted_container(request.machine, &loaded) else {
            continue;
        };
        let Ok((container, id, case, findings)) = containers.get(item) else {
            continue;
        };
        if container.solution.is_empty() {
            continue;
        }
        let id = id.copied().unwrap_or_else(|| SampleId(rand::random()));
        commands.entity(item).insert(id);
        let mut report = AnalysisReport::measure(
            &container.solution,
            &db,
            id.0,
            time.elapsed_secs_f64(),
            case.map(|case| case.0),
        );
        report.findings = findings.map(|findings| findings.text.clone());
        if let Some(trace) = security.as_mut().and_then(|s| {
            s.traces
                .iter_mut()
                .find(|t| report.case == Some(t.id) && report.sample == t.sample)
        }) {
            trace.next_revision = trace.next_revision.saturating_add(1);
            report.revision = trace.next_revision;
        }
        commands
            .entity(request.machine)
            .insert(AnalyzerSnapshot { item, report });
    }
}

// A snapshot belongs to one continuous loading of a sample. Merely putting
// the same unchanged bottle back must not resurrect an earlier analysis.
fn sample_unloaded(
    event: On<Discard, InSlot>,
    mut commands: Commands,
    snapshots: Query<(Entity, &AnalyzerSnapshot)>,
    slots: Query<&InSlot>,
    runs: Query<(), With<HplcReport>>,
) {
    for (machine, snapshot) in &snapshots {
        if snapshot.item == event.entity {
            commands.entity(machine).try_remove::<AnalyzerSnapshot>();
        }
    }
    if let Ok(slot) = slots.get(event.entity) {
        if runs.contains(slot.0) {
            commands.entity(slot.0).try_remove::<HplcReport>();
        }
    }
}

fn report_collected(
    event: On<Insert, InventorySlot>,
    mut commands: Commands,
    reports: Query<(), With<ReportOutput>>,
) {
    if reports.contains(event.entity) {
        commands.entity(event.entity).try_remove::<ReportOutput>();
    }
}

#[allow(clippy::too_many_arguments)]
fn print(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<PrintReportRequested>>,
    machines: Query<(
        &Machine,
        &Transform,
        &crate::lab::Solid,
        Option<&crate::machines::Facing>,
        &AnalyzerSnapshot,
    )>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    bodies: Query<&crate::body::Body>,
    blood: Query<&crate::body::Bloodstream>,
    samples: Query<(&Container, &InSlot)>,
    outputs: Query<&ReportOutput>,
    inventory: Query<&InventorySlot>,
    hands: Query<&crate::containers::ActiveHand>,
) {
    let mut occupied: std::collections::HashSet<_> = outputs.iter().map(|o| o.0).collect();
    // Two prints in one frame must not both claim the same inventory cell.
    let mut reserved: Vec<(Entity, CarrySlot)> = Vec::new();
    for request in requests.read() {
        if occupied.contains(&request.machine) {
            continue;
        }
        let Ok((machine, transform, solid, facing, snapshot)) = machines.get(request.machine)
        else {
            continue;
        };
        let Some(player) = crate::machines::authorized_machine_actor(
            request.client_id,
            request.turn,
            Some(machine),
            &[MachineKind::Analyzer],
            &chemists,
            &bodies,
            &blood,
        ) else {
            continue;
        };
        let Ok((sample, slot)) = samples.get(snapshot.item) else {
            continue;
        };
        if slot.0 != request.machine
            || snapshot.report.id != request.report_id
            || !snapshot.report.matches(&sample.solution, &db)
        {
            continue;
        }
        let position = crate::machines::front_of(transform, solid, facing, 0.02);
        let report = spawn(&mut commands, snapshot.report.clone(), position);

        // Straight into a free hand where there is one, active hand first,
        // exactly as packaging does. Paper left on the floor beside the
        // machine is easy to walk away from without noticing.
        let preferred = hands.get(player).ok().map(|hand| CarrySlot::Hand(hand.0));
        let cell = free_carry_slot(player, preferred, &inventory, &reserved);
        if let Some(slot) = cell {
            reserved.push((player, slot));
        }
        crate::machines::place_output(&mut commands, report, player, cell, position);
        // An uncollected sheet still blocks a reprint; one that went straight
        // into a pocket is already collected, so the machine is free again.
        if cell.is_none() {
            commands
                .entity(report)
                .insert(ReportOutput(request.machine));
            occupied.insert(request.machine);
        }
    }
}
fn clear_output(
    mut commands: Commands,
    collected: Query<Entity, (With<ReportOutput>, Or<(With<InventorySlot>, With<HeldBy>)>)>,
) {
    for item in &collected {
        commands.entity(item).remove::<ReportOutput>();
    }
}
/// A report in one hand and a container in the other: the combine-hands verb
/// clips the paper onto the container. `machines::handle_combine_hands` reads
/// the same request and passes over this pair, because paper is no container.
fn clip_report(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<crate::machines::CombineHandsRequested>>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    active: Query<&crate::containers::ActiveHand>,
    held: Query<(Entity, &InventorySlot)>,
    reports: Query<&AnalysisReport>,
    containers: Query<(), With<Container>>,
) {
    for request in requests.read() {
        let Some(player) = crate::machines::chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok(hand) = active.get(player) else {
            continue;
        };
        let in_hand = |hand| crate::containers::item_in_hand(player, hand, &held);
        let (Some(a), Some(b)) = (in_hand(hand.0), in_hand(hand.0.other())) else {
            continue;
        };
        let (paper, bottle) = if containers.contains(b) {
            (a, b)
        } else {
            (b, a)
        };
        let (Ok(report), true) = (reports.get(paper), containers.contains(bottle)) else {
            continue;
        };
        commands
            .entity(bottle)
            .insert(ClippedReport(report.clone()));
        commands.entity(paper).despawn();
    }
}

pub fn spawn(commands: &mut Commands, report: AnalysisReport, position: Vec3) -> Entity {
    commands
        .spawn((
            Replicated,
            report,
            Transform::from_translation(position),
            Visibility::default(),
            crate::interaction::Interactable::new("Analysis report"),
            crate::until_we_leave_the_lab(),
        ))
        .id()
}
fn dress(
    mut commands: Commands,
    papers: Query<Entity, Added<AnalysisReport>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for entity in &papers {
        commands.entity(entity).insert((
            Mesh3d(meshes.add(Cuboid::new(0.16, 0.003, 0.22))),
            MeshMaterial3d(materials.add(Color::srgb(0.91, 0.9, 0.81))),
        ));
        commands.entity(entity).with_children(|paper| {
            for line in 0..11 {
                paper.spawn((
                    Mesh3d(meshes.add(Cuboid::new(
                        if line < 2 {
                            0.11
                        } else {
                            0.09 + (line % 3) as f32 * 0.008
                        },
                        0.001,
                        0.002,
                    ))),
                    MeshMaterial3d(materials.add(Color::srgb(0.12, 0.18, 0.2))),
                    Transform::from_xyz(-0.005, 0.0025, -0.075 + line as f32 * 0.013),
                ));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::ContainerKind;
    use chem_sim::{ChemData, Units};

    fn fixture() -> (App, Entity, Entity, ClientId) {
        let db = ChemDb(
            ChemData::from_ron(
                include_str!("../assets/data/chem.reagents.ron"),
                include_str!("../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let mut sample = Container::new(ContainerKind::Bottle);
        let _ = sample.solution.add(db.reagent("water"), Units::whole(8));
        let mut app = App::new();
        app.insert_resource(db)
            .init_resource::<Time>()
            .add_message::<FromClient<crate::machines::AnalyzeRequested>>()
            .add_message::<FromClient<PrintReportRequested>>()
            .add_observer(sample_unloaded)
            .add_observer(report_collected)
            .add_systems(Update, (scan, print, clear_output).chain());
        let client = ClientId::Client(app.world_mut().spawn_empty().id());
        let player = app
            .world_mut()
            .spawn(crate::player::Chemist { client })
            .id();
        let mut machine = Machine::new(MachineKind::Analyzer);
        machine.in_use_by = Some(player);
        let machine = app
            .world_mut()
            .spawn((
                machine,
                Transform::default(),
                crate::lab::Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ))
            .id();
        let sample = app
            .world_mut()
            .spawn((
                sample,
                InSlot(machine),
                SampleId(123),
                crate::security_case::CaseSample(456),
            ))
            .id();
        (app, machine, sample, client)
    }

    fn analyze(app: &mut App, machine: Entity, client: ClientId) -> AnalysisReport {
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: crate::machines::AnalyzeRequested { turn: 0, machine },
        });
        app.update();
        app.world()
            .get::<AnalyzerSnapshot>(machine)
            .unwrap()
            .report
            .clone()
    }

    fn request_print(app: &mut App, machine: Entity, id: u64, client: ClientId) {
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: PrintReportRequested {
                turn: 0,
                machine,
                report_id: id,
            },
        });
    }

    fn reports(app: &mut App) -> Vec<(Entity, AnalysisReport)> {
        app.world_mut()
            .query::<(Entity, &AnalysisReport)>()
            .iter(app.world())
            .map(|(e, r)| (e, r.clone()))
            .collect()
    }

    #[test]
    fn purification_requires_a_new_scan_and_prints_effects_for_the_retained_product() {
        use crate::machines::{handle_purify, hplc, PurifyRequested};
        use chem_sim::Units;

        let (mut app, machine, item, client) = fixture();
        app.add_message::<FromClient<PurifyRequested>>()
            .add_systems(Update, handle_purify.after(scan).before(print));
        let db = app.world().resource::<ChemDb>();
        let kelotane = db.reagent("kelotane");
        let delayed = db.reagent("epoetin_alfa");
        let mut sample = app.world_mut().get_mut::<Container>(item).unwrap();
        let _ = sample.solution.add_profiled(kelotane, Units::whole(8), 0.80, 7.0);
        let _ = sample.solution.add(delayed, Units::whole(2));

        let original = analyze(&mut app, machine, client);
        request_print(&mut app, machine, original.id, client);
        app.update();
        let original_paper = &reports(&mut app)[0].1;
        let text = original_paper.read(Some(app.world().resource::<ChemDb>()));
        for detail in ["Kelotane", "Treats burns.", "Overdose above 15u", "Epoetin Alfa", "after 20s", "slippery underfoot"] {
            assert!(text.contains(detail), "missing {detail} in {text}");
        }

        let sample = &app.world().get::<Container>(item).unwrap().solution;
        let forecast = hplc::pass(app.world().resource::<ChemDb>(), sample, kelotane).unwrap().report;
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: PurifyRequested {
                turn: 0,
                machine,
                item,
                forecast,
            },
        });
        request_print(&mut app, machine, original.id, client);
        app.update();
        assert_eq!(reports(&mut app).len(), 1);
        let refined = analyze(&mut app, machine, client);
        assert_eq!((refined.sample, refined.case), (original.sample, original.case));
        assert_eq!(refined.chemicals.len(), 1);
        assert_eq!(refined.chemicals[0].amount_raw, forecast.product_amount.raw());
        request_print(&mut app, machine, refined.id, client);
        app.update();

        let printed = reports(&mut app);
        assert!(printed.iter().any(|(_, report)| report == &original));
        let copy = &printed.iter().find(|(_, report)| report.id == refined.id).unwrap().1;
        let saved: AnalysisReport = ron::from_str(&ron::ser::to_string(&copy).unwrap()).unwrap();
        let text = saved.read(Some(app.world().resource::<ChemDb>()));
        assert!(text.contains("95.0% purity") && text.contains("Overdose above 15u"));
        assert!(!text.contains("Epoetin Alfa"));

        app.world_mut().entity_mut(item).remove::<InSlot>();
        assert!(app.world().get::<HplcReport>(machine).is_none());
    }

    #[test]
    fn repeated_prints_wait_for_collection_and_keep_an_immutable_identity() {
        let (mut app, machine, sample, client) = fixture();
        let measurement = analyze(&mut app, machine, client);
        assert_eq!(measurement.sample, 123);
        assert_eq!(measurement.case, Some(456));
        let player = app
            .world()
            .get::<Machine>(machine)
            .unwrap()
            .in_use_by
            .unwrap();

        // A printed sheet goes straight into a free pocket, so it is collected
        // the moment it exists and never blocks the next print.
        request_print(&mut app, machine, measurement.id, client);
        app.update();
        let papers = reports(&mut app);
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].1, measurement);
        assert_eq!(
            app.world()
                .get::<InventorySlot>(papers[0].0)
                .map(|s| s.owner),
            Some(player),
            "a printed report must land in the chemist's hands, not on the floor"
        );
        assert!(app.world().get::<ReportOutput>(papers[0].0).is_none());

        // Fill every pocket: the next sheet has nowhere to go but the floor,
        // and that one *does* hold the output until it is picked up.
        for slot in crate::containers::all_carry_slots() {
            app.world_mut().spawn(InventorySlot {
                owner: player,
                slot,
            });
        }
        request_print(&mut app, machine, measurement.id, client);
        request_print(&mut app, machine, measurement.id, client);
        app.update();
        let papers = reports(&mut app);
        assert_eq!(papers.len(), 2, "the blocked machine must print only once");
        let dropped = papers
            .iter()
            .find(|(entity, _)| app.world().get::<ReportOutput>(*entity).is_some())
            .expect("the uncollected sheet keeps its output marker");
        assert!(app.world().get::<InventorySlot>(dropped.0).is_none());

        // Collecting it frees the machine to print again.
        app.world_mut().entity_mut(dropped.0).insert((
            InventorySlot {
                owner: player,
                slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
            },
            HeldBy(player),
        ));
        request_print(&mut app, machine, measurement.id, client);
        app.update();
        assert_eq!(reports(&mut app).len(), 3);
        assert!(reports(&mut app).iter().all(|(_, r)| *r == measurement));
        let papers = reports(&mut app);
        app.world_mut()
            .get_mut::<Container>(sample)
            .unwrap()
            .solution
            .clear();
        assert_eq!(
            app.world().get::<AnalysisReport>(papers[0].0).unwrap(),
            &measurement
        );
        assert!(!measurement.matches(
            &app.world().get::<Container>(sample).unwrap().solution,
            app.world().resource::<ChemDb>()
        ));
    }

    #[test]
    fn trace_scan_revision_survives_a_restarted_session_clock() {
        let (mut app, machine, _, client) = fixture();
        let mut state = crate::security_case::SecurityCaseState::default();
        state.traces.push(ron::from_str("(id:456,campaign:(9),sample:123,at:(0.0,0.0,0.0),collected:true,delivered:true,finding:None,retry_left:0.0,next_revision:7)").unwrap());
        app.insert_resource(state);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(100));
        let old = analyze(&mut app, machine, client);
        assert_eq!(old.revision, 8);
        let saved = ron::to_string(
            app.world()
                .resource::<crate::security_case::SecurityCaseState>(),
        )
        .unwrap();
        app.insert_resource(
            ron::from_str::<crate::security_case::SecurityCaseState>(&saved).unwrap(),
        );
        app.insert_resource(Time::<()>::default());
        let newer = analyze(&mut app, machine, client);
        assert_eq!(newer.revision, 9);
        assert!(newer.scanned_at < old.scanned_at);
        request_print(&mut app, machine, newer.id, client);
        app.update();
        assert_eq!(reports(&mut app)[0].1.revision, 9);
        assert_eq!(
            newer,
            postcard::from_bytes::<AnalysisReport>(&postcard::to_allocvec(&newer).unwrap())
                .unwrap()
        );
    }

    #[test]
    fn unloading_and_reinserting_the_same_sample_requires_a_new_scan() {
        let (mut app, machine, sample, client) = fixture();
        let old = analyze(&mut app, machine, client);
        app.world_mut().entity_mut(sample).remove::<InSlot>();
        app.world_mut().entity_mut(sample).insert(InSlot(machine));
        request_print(&mut app, machine, old.id, client);
        app.update();
        assert!(app.world().get::<AnalyzerSnapshot>(machine).is_none());
        assert!(reports(&mut app).is_empty());
        let current = analyze(&mut app, machine, client);
        assert_eq!(current.sample, old.sample);
        assert_ne!(current.id, old.id);
        request_print(&mut app, machine, current.id, client);
        app.update();
        assert_eq!(reports(&mut app).len(), 1);
    }

    #[test]
    fn stale_measurements_and_non_owners_cannot_print() {
        let (mut app, machine, sample, client) = fixture();
        let measurement = analyze(&mut app, machine, client);
        let stranger = ClientId::Client(app.world_mut().spawn_empty().id());
        app.world_mut()
            .spawn(crate::player::Chemist { client: stranger });
        request_print(&mut app, machine, measurement.id, stranger);
        request_print(&mut app, machine, measurement.id.wrapping_add(1), client);
        app.update();
        assert!(reports(&mut app).is_empty());
        app.world_mut()
            .get_mut::<Container>(sample)
            .unwrap()
            .solution
            .temperature
            .0 += 10.0;
        request_print(&mut app, machine, measurement.id, client);
        app.update();
        assert!(reports(&mut app).is_empty());
    }

    #[test]
    fn an_unauthorized_scan_cannot_block_the_owner_in_the_same_frame() {
        let (mut app, machine, _, owner) = fixture();
        let stranger = ClientId::Client(app.world_mut().spawn_empty().id());
        app.world_mut()
            .spawn(crate::player::Chemist { client: stranger });
        for client in [stranger, owner] {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: crate::machines::AnalyzeRequested { turn: 0, machine },
            });
        }
        app.update();
        let snapshot = app
            .world()
            .get::<AnalyzerSnapshot>(machine)
            .expect("the authorized scan must still be processed");
        assert_eq!(snapshot.report.sample, 123);
        assert_eq!(snapshot.report.case, Some(456));
    }

    #[test]
    fn report_and_print_request_survive_actual_wire_serialization() {
        let (mut app, machine, _, client) = fixture();
        let report = analyze(&mut app, machine, client);
        let encoded = postcard::to_allocvec(&report).unwrap();
        assert_eq!(
            postcard::from_bytes::<AnalysisReport>(&encoded).unwrap(),
            report
        );
        let request = PrintReportRequested {
            turn: 0,
            machine,
            report_id: report.id,
        };
        let encoded = postcard::to_allocvec(&request).unwrap();
        let mut decoded = postcard::from_bytes::<PrintReportRequested>(&encoded).unwrap();
        assert_eq!(decoded.machine, machine);
        assert_eq!(decoded.report_id, report.id);
        let remote = app.world_mut().spawn_empty().id();
        decoded.map_entities(&mut (machine, remote));
        assert_eq!(decoded.machine, remote);
        assert_eq!(decoded.report_id, report.id);
        let encoded = postcard::to_allocvec(&AnalyzerSnapshot {
            item: machine,
            report: report.clone(),
        })
        .unwrap();
        let mut snapshot = postcard::from_bytes::<AnalyzerSnapshot>(&encoded).unwrap();
        assert_eq!(snapshot.report, report);
        <AnalyzerSnapshot as Component>::map_entities(&mut snapshot, &mut (machine, remote));
        assert_eq!(snapshot.item, remote);
        assert_eq!(
            snapshot.report, report,
            "mapping live entities must not alter stable sample or case IDs"
        );
        let bytes = postcard::to_allocvec(&ReportOutput(machine)).unwrap();
        let mut output: ReportOutput = postcard::from_bytes(&bytes).unwrap();
        <ReportOutput as Component>::map_entities(&mut output, &mut (machine, remote));
        assert_eq!(output.0, remote);
    }

    /// Falsified by dropping `clip_report` from the schedule, or by letting it
    /// act on two bottles.
    #[test]
    fn a_report_clips_onto_the_bottle_in_the_other_hand() {
        use crate::containers::{ActiveHand, CarrySlot, Hand};
        let (mut app, machine, _, client) = fixture();
        let report = analyze(&mut app, machine, client);
        app.add_message::<FromClient<crate::machines::CombineHandsRequested>>()
            .add_systems(Update, clip_report);
        let player = app
            .world_mut()
            .query::<(Entity, &crate::player::Chemist)>()
            .single(app.world())
            .unwrap()
            .0;
        app.world_mut()
            .entity_mut(player)
            .insert(ActiveHand(Hand::Right));
        let hold = |app: &mut App, hand, item: Entity| {
            app.world_mut().entity_mut(item).insert(InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(hand),
            });
        };
        let combine = |app: &mut App| {
            app.world_mut().write_message(FromClient {
                client_id: client,
                message: crate::machines::CombineHandsRequested,
            });
            app.update();
        };
        let bottle = app
            .world_mut()
            .spawn(Container::new(ContainerKind::Bottle))
            .id();
        let other = app
            .world_mut()
            .spawn(Container::new(ContainerKind::Bottle))
            .id();
        hold(&mut app, Hand::Left, bottle);
        hold(&mut app, Hand::Right, other);
        combine(&mut app);
        assert!(app.world().get::<ClippedReport>(bottle).is_none());
        assert!(app.world().get::<ClippedReport>(other).is_none());

        app.world_mut().despawn(other);
        let paper = spawn(&mut app.world_mut().commands(), report.clone(), Vec3::ZERO);
        app.world_mut().flush();
        hold(&mut app, Hand::Right, paper);
        combine(&mut app);
        assert_eq!(
            app.world().get::<ClippedReport>(bottle),
            Some(&ClippedReport(report))
        );
        assert!(
            app.world().get_entity(paper).is_err(),
            "the paper went with it"
        );
    }
    #[test]
    fn a_purity_report_certifies_proportional_remainders_but_not_dilution_or_refills() {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../assets/data/chem.reagents.ron"),
            include_str!("../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let db = ChemDb(data);
        let mut contents = Solution::unbounded();
        let _ = contents.add(db.reagent("kelotane"), chem_sim::Units::whole(30));
        let report = AnalysisReport::measure(&contents, &db, 5, 0.0, None);
        let _ = contents.split(chem_sim::Units::whole(5));
        assert!(!report.matches(&contents, &db));
        assert!(report.certifies_remaining(&contents, &db));
        let _ = contents.add(db.reagent("water"), chem_sim::Units::whole(5));
        assert!(!report.certifies_remaining(&contents, &db));
        contents.clear();
        let _ = contents.add(db.reagent("kelotane"), chem_sim::Units::whole(35));
        assert!(!report.certifies_remaining(&contents, &db));
        contents.clear();
        let _ = contents.add(db.reagent("kelotane"), chem_sim::Units::whole(20));
        let _ = contents.add(db.reagent("water"), chem_sim::Units::whole(10));
        let mixed_report = AnalysisReport::measure(&contents, &db, 6, 0.0, None);
        let _ = contents.split(chem_sim::Units::whole(5));
        assert!(mixed_report.certifies_remaining(&contents, &db));
        contents.clear();
        let _ = contents.add(db.reagent("kelotane"), chem_sim::Units::whole(10));
        let _ = contents.add(db.reagent("water"), chem_sim::Units::whole(10));
        assert!(
            !mixed_report.certifies_remaining(&contents, &db),
            "selective removal changes the certified composition"
        );
    }
}
