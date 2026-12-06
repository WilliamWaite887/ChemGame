//! Security asking Chemistry for what its real work needs.
//!
//! Security used to draw generic orders off the shared pool and never use what
//! it was handed. Every ask now comes from something on the station:
//!
//! - **Its restraint kit** ([`Remedy::Restraint`]) is its store, the way
//!   Botany's nutrient tank is: kit checks, pursuits and raids use it up, and
//!   only chemistry that subdues puts it back.
//! - **What it finds** ([`Remedy::Analysis`]): a loose drug or a spill an
//!   officer really inspected, something a patrol turned up (authored), or a
//!   spy trace's sample. The officer hands the lab the bottle and takes it back
//!   with its printed report clipped on.
//! - **Its bruises**: an officer hurt too lightly for Medical asks the lab
//!   himself rather than be written up.
//!
//! Asks go through [`send_tech`] and [`Asks`], like Engineering's and Botany's.

use std::collections::HashMap;

use bevy::prelude::*;
use chem_sim::{Category, Solution, Units};

use super::remedies::{send_tech, units_that_work, Asks, PATIENCE, REMEDY_UNITS, RETRY_SECONDS};
use super::supply::DepartmentSupplies;
use super::IncidentKind;
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::containers::{Container, ContainerKind};
use crate::crew::{CrewMember, CrewRoute};
use crate::order_intake::PendingOrder;
use crate::orders::{
    analysis_request, analysis_sample, DeliveryReceipt, Department, Need, Order, Remedy,
    RetainsDelivery,
};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

/// Receipt name for the restraint kit, and its key in the ask book.
pub(super) const KIT_REQUEST: &str = "security:kit";
const KIT_KEY: &str = "kit";
/// What one routine kit check uses, and how often one runs: about forty
/// minutes from full, the old clock's pace.
/// ponytail: flat constants; tune from a playtest log.
pub(super) const KIT_DRAW: f32 = super::supply::STOCK_PER_UNIT;
pub(super) const KIT_CHECK_SECONDS: f32 = 60.0;
/// What a pursuit or a raid takes out of the kit.
pub(crate) const KIT_USE_DRAW: f32 = 0.08;
/// What the kit holds before anything has been delivered.
const DEFAULT_KIT: &str = "pax";
/// Finds waiting on the lab at once, and the least time between two.
const MAX_FINDS: usize = 2;
const FIND_COOLDOWN: f32 = 240.0;
/// Units an officer bags from something real.
const SAMPLE_UNITS: i32 = 10;
/// Long enough to analyse, print and clip.
const ANALYSIS_PATIENCE: f32 = 420.0;
/// Damage an officer will walk to the counter about, below what Medical takes.
const MINOR_DAMAGE: i32 = 5;
const FIRST_AID_COOLDOWN: f32 = 600.0;

/// Something an officer found and wants identified. The bottle is only handed
/// over once the order is accepted.
#[derive(Clone, Debug)]
struct Find {
    sample: u64,
    contents: Solution,
    what: String,
}

/// Finds waiting on the lab. Host only.
/// ponytail: not saved; a reload forgets a find nobody has handed over yet.
#[derive(Resource, Default)]
pub(crate) struct SecurityFinds {
    finds: Vec<Find>,
    next_at: f32,
    /// Bottles and spills already sampled, so a lingering one is bagged once.
    bagged: std::collections::HashSet<Entity>,
}

impl SecurityFinds {
    /// Whether there is room for another find right now.
    pub(crate) fn wants(&self, now: f32) -> bool {
        self.finds.len() < MAX_FINDS && now >= self.next_at
    }

    /// Queues a find, `what` as the officer would say it. `false` when the
    /// lab has enough already, or there was nothing to bag.
    pub(crate) fn offer(&mut self, now: f32, contents: Solution, what: impl Into<String>) -> bool {
        if !self.wants(now) || !contents.total_volume().is_positive() {
            return false;
        }
        self.finds.push(Find {
            sample: rand::random(),
            contents,
            what: what.into(),
        });
        self.next_at = now + FIND_COOLDOWN;
        true
    }

    /// [`Self::offer`] a sample of something real in the world, at most once
    /// per `source`.
    pub(crate) fn offer_from(
        &mut self,
        source: Entity,
        now: f32,
        mut contents: Solution,
        what: impl Into<String>,
    ) -> bool {
        if self.bagged.contains(&source) {
            return false;
        }
        let sample = contents.split(Units::whole(SAMPLE_UNITS));
        let bagged = self.offer(now, sample, what);
        if bagged {
            self.bagged.insert(source);
        }
        bagged
    }
}

/// Host only.
#[derive(Resource, Default)]
pub(super) struct SecurityAsks {
    asks: Asks,
    /// The restraint chemical last stocked.
    /// ponytail: not saved; a reload falls back to [`DEFAULT_KIT`].
    kit: Option<String>,
    /// The one officer at the counter about an injury, and when each asked.
    first_aid: Option<Entity>,
    first_aid_asked: HashMap<String, f32>,
}

impl SecurityAsks {
    /// What a kit check handles: the last restraint chemical stocked.
    pub(super) fn kit(&self) -> &str {
        self.kit.as_deref().unwrap_or(DEFAULT_KIT)
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<SecurityAsks>()
        .init_resource::<SecurityFinds>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            |mut asks: ResMut<SecurityAsks>, mut finds: ResMut<SecurityFinds>| {
                *asks = SecurityAsks::default();
                *finds = SecurityFinds::default();
            },
        )
        .add_systems(
            Update,
            (
                ask_for_security,
                hand_over_finds,
                receive_security,
                ask_for_first_aid,
            )
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// Sends an officer to the counter for the kit when it runs low, and for each
/// find or spy-trace sample waiting on the lab.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_security(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    supplies: Option<Res<DepartmentSupplies>>,
    finds: Res<SecurityFinds>,
    cases: Option<Res<crate::security_case::SecurityCaseState>>,
    asking: Query<(), Or<(With<PendingOrder>, With<Order>)>>,
    crew: Query<&CrewMember>,
    samples: Query<&crate::analysis_reports::SampleId>,
    mut state: ResMut<SecurityAsks>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
    stock: (
        Option<Res<super::aid::AidIntakes>>,
        Query<(Entity, &crate::orders::RetainsDelivery, &PendingOrder)>,
        Query<&crate::orders::RetainsDelivery, Or<(With<PendingOrder>, With<Order>)>>,
    ),
) {
    let (intakes, visitors, active) = stock;
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    // (key, remedy, plea, request)
    let mut wanted: Vec<(String, Remedy, String, String)> = Vec::new();
    let kit_empty = supplies
        .as_deref()
        .is_some_and(|supplies| supplies.run_out(Department::Security));
    if !kit_empty {
        super::remedies::withdraw_restock(&mut commands, KIT_REQUEST, &visitors);
    }
    let kit_coming = intakes.as_deref().is_some_and(|intakes| {
        intakes
            .incoming_for(
                Department::Security,
                Remedy::Restraint,
                now - super::aid::COLLECTION_GRACE_SECONDS,
                &db,
            )
            .is_positive()
    });
    let other_restock = active
        .iter()
        .any(|order| order.request.starts_with("stock:Security:"));
    if kit_empty && !kit_coming && !other_restock {
        wanted.push((
            KIT_KEY.into(),
            Remedy::Restraint,
            "The restraint kit's empty. Last suspect walked straight past us. Whatever you've got that puts someone down without putting them in Medical.".into(),
            KIT_REQUEST.into(),
        ));
    } else {
        state.asks.forget(KIT_KEY);
    }
    for find in &finds.finds {
        wanted.push((
            format!("{:016x}", find.sample),
            Remedy::Analysis,
            format!(
                "Found {}. Could be anything. Find out what's in it and give me the bottle back with the report.",
                find.what
            ),
            analysis_request(find.sample),
        ));
    }
    for (sample, plea) in cases
        .as_deref()
        .map(crate::security_case::traces_awaiting_analysis)
        .unwrap_or_default()
        .into_iter()
        // A vial poured away or lost can never come back: stop asking.
        .filter(|(sample, _)| samples.iter().any(|id| id.0 == *sample))
    {
        wanted.push((
            format!("{sample:016x}"),
            Remedy::Analysis,
            plea,
            analysis_request(sample),
        ));
    }

    for (key, remedy, plea, request) in wanted {
        if !state
            .asks
            .ready(&key, now, RETRY_SECONDS, |officer| asking.contains(officer))
        {
            continue;
        }
        let analysis = remedy == Remedy::Analysis;
        let reagent = db.reagent(remedy.reference());
        let order = Order {
            reagent,
            specific: false,
            minimum_purity: 0.0,
            amount: if analysis {
                Units::whole(1)
            } else {
                crate::orders::deliverable_amount(&db, reagent, Units::whole(REMEDY_UNITS))
            },
            plea,
            patience: if analysis {
                ANALYSIS_PATIENCE
            } else {
                PATIENCE
            },
            waited: 0.0,
            remedy: Some(remedy),
            preferred_form: None,
        };
        match send_tech(
            &mut commands,
            &mut intake,
            &mut residents,
            &crew,
            "Security",
            order,
            request,
            if analysis {
                "analysis request"
            } else {
                "kit request"
            },
        ) {
            Some(officer) => state.asks.sent(&key, officer, now, RETRY_SECONDS),
            None => state.asks.later(&key, now + 2.0),
        }
    }
}

/// The officer hands the find over once the order is taken: a bottle on the
/// counter carrying the sample's id.
fn hand_over_finds(
    mut commands: Commands,
    accepted: Query<(&RetainsDelivery, &Transform, Option<&CrewRoute>), Added<Order>>,
    mut finds: ResMut<SecurityFinds>,
    stations: Option<Res<crate::lab::DeliveryStations>>,
    solids: Query<(&Transform, &crate::lab::Solid)>,
) {
    for (retains, at, route) in &accepted {
        let Some(sample) = analysis_sample(&retains.request) else {
            continue;
        };
        let Some(index) = finds.finds.iter().position(|find| find.sample == sample) else {
            continue;
        };
        let mut find = finds.finds.remove(index);
        let lane = route.map_or(crate::lab::DeliveryLane::Public, |route| {
            route.delivery_lane
        });
        let drop = stations.as_deref().map_or(at.translation, |stations| {
            stations.station(lane).drop_position(1.7)
        });
        let solids: Vec<_> = solids
            .iter()
            .map(|(at, solid)| (at.translation, solid.half_extents))
            .collect();
        let position = crate::lab::resting_place(drop, at.translation, &solids) + Vec3::Y * 0.08;
        let mut bottle = Container::new(ContainerKind::Bottle);
        let _ = find
            .contents
            .transfer_to(&mut bottle.solution, ContainerKind::Bottle.capacity());
        let entity =
            crate::containers::spawn_container(&mut commands, ContainerKind::Bottle, position);
        commands.entity(entity).insert((
            bottle,
            crate::analysis_reports::SampleId(sample),
            // Security's own sample in the lab's hands: no raid or drug
            // inspection takes it for the lab's contraband.
            crate::security_case::CaseSample(sample),
            crate::labels::Label("Security sample".into()),
        ));
    }
}

/// Loads `units` of what subdues out of `contents` into the restraint kit,
/// from the window or Security's supply intake alike. The kit is then that
/// chemical: it is what an officer's restraint actually does.
pub(super) fn stock_kit(
    state: &mut SecurityAsks,
    supplies: Option<&mut DepartmentSupplies>,
    contents: &chem_sim::Solution,
    units: Units,
    db: &ChemDb,
) {
    if let Some(supplies) = supplies {
        supplies.refill(
            Department::Security,
            units.as_f32() * super::supply::STOCK_PER_UNIT,
        );
    }
    state.kit = contents
        .iter()
        .filter(|(id, _)| Remedy::Restraint.accepts(db.reagents.get(*id)))
        .max_by_key(|(_, amount)| amount.raw())
        .map(|(id, _)| db.reagents.get(id).key.clone());
}

/// What subdues restocks the kit; a report on a find or a trace tells
/// Security what it had.
#[allow(clippy::too_many_arguments)]
fn receive_security(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut receipts: MessageReader<DeliveryReceipt>,
    mut supplies: Option<ResMut<DepartmentSupplies>>,
    intakes: Option<Res<super::AidIntakes>>,
    mut cases: Option<ResMut<crate::security_case::SecurityCaseState>>,
    lockers: Query<(Entity, &Transform), With<crate::security_case::CaseLocker>>,
    mut state: ResMut<SecurityAsks>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    let Some(db) = db else {
        receipts.clear();
        return;
    };
    for receipt in receipts.read() {
        let (speaker, line) = if receipt.request == KIT_REQUEST {
            let working = units_that_work(&receipt.accepted, Remedy::Restraint, &db);
            let line = if working >= Units::whole(REMEDY_UNITS) {
                let reserved = intakes.as_deref().map_or(Units::ZERO, |intakes| {
                    intakes.incoming_for(
                        Department::Security,
                        Remedy::Restraint,
                        f32::NEG_INFINITY,
                        &db,
                    )
                });
                let room = supplies.as_deref().map_or(working, |supplies| {
                    supplies.class_room(Department::Security, Remedy::Restraint)
                });
                let landed = working.min((room - reserved).clamp_non_negative());
                if landed.is_positive() {
                    stock_kit(
                        &mut state,
                        supplies.as_deref_mut(),
                        &receipt.accepted,
                        landed,
                        &db,
                    );
                }
                "That'll restock the kit. Cheers, Chemistry.".to_string()
            } else {
                state
                    .asks
                    .later(KIT_KEY, time.elapsed_secs() + RETRY_SECONDS);
                "That won't hold anyone. I'll be back.".to_string()
            };
            (receipt.recipient.clone(), line)
        } else if analysis_sample(&receipt.request).is_some() {
            let Some(report) = receipt.report.as_ref() else {
                continue;
            };
            match cases
                .as_deref_mut()
                .and_then(|cases| crate::security_case::record_trace_report(cases, report))
            {
                Some(reading) => (
                    "Warden Bex".to_string(),
                    reading.trim_start_matches("Bex: ").replace('\n', " "),
                ),
                None => (
                    receipt.recipient.clone(),
                    file_find(&mut commands, &db, &receipt.accepted, &lockers),
                ),
            }
        } else {
            continue;
        };
        if let Some(radio) = radio.as_deref_mut() {
            radio.push(RadioEntry::new(RadioChannel::Security, line).speaker(speaker));
        }
    }
}

/// Whether Security keeps something like this: contraband, or a poison.
fn worrying(db: &ChemDb, id: chem_sim::ReagentId) -> bool {
    let reagent = db.reagents.get(id);
    reagent.categories.contains(&Category::Illicit)
        || reagent.categories.contains(&Category::Poisons)
        || reagent.controlled
        || reagent.explosive.is_some()
}

/// What Security makes of a find once the report is back, judged on what is
/// really in the bottle. Anything worth keeping goes in the evidence locker,
/// where it is filed exactly as a raid's seizures are.
fn file_find(
    commands: &mut Commands,
    db: &ChemDb,
    accepted: &Solution,
    lockers: &Query<(Entity, &Transform), With<crate::security_case::CaseLocker>>,
) -> String {
    let name = |id| db.reagents.get(id).name.clone();
    let worst = accepted
        .iter()
        .filter(|(id, amount)| amount.is_positive() && worrying(db, *id))
        .max_by_key(|(_, amount)| amount.raw())
        .map(|(id, _)| id);
    let Some(worst) = worst else {
        let what = accepted
            .iter()
            .max_by_key(|(_, amount)| amount.raw())
            .map_or_else(|| "Nothing".to_string(), |(id, _)| name(id));
        return format!(
            "{what}. It's just {}. Novak owes me twenty credits.",
            what.to_lowercase()
        );
    };
    if let Some((locker, at)) = lockers.iter().next() {
        let mut bottle = Container::new(ContainerKind::Bottle);
        let _ = accepted
            .clone()
            .transfer_to(&mut bottle.solution, ContainerKind::Bottle.capacity());
        let entity =
            crate::containers::spawn_container(commands, ContainerKind::Bottle, at.translation);
        commands.entity(entity).insert((
            bottle,
            crate::containers::Stored(locker),
            crate::security_case::CaseCustody(0),
            Visibility::Hidden,
        ));
    }
    format!("{}. Logged into evidence.", name(worst))
}

/// What an officer's own body needs, read the way Medical reads a casualty.
fn first_aid_need(body: &Body, blood: &Bloodstream) -> Option<Need> {
    match crate::crew::utility_casualty_kind(body, Some(blood)) {
        IncidentKind::BruteInjury => Some(Need::Bleeding),
        IncidentKind::Burn => Some(Need::Burns),
        IncidentKind::Poisoning => Some(Need::Poisoning),
        IncidentKind::Suffocation => Some(Need::Breathing),
        IncidentKind::HeadInjury => Some(Need::Concussion),
        _ => None,
    }
}

/// An officer hurt, but not badly enough for Medical, asks the lab himself and
/// drinks what he is handed. One at a time, each no more than every
/// [`FIRST_AID_COOLDOWN`].
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_first_aid(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    asking: Query<(), Or<(With<PendingOrder>, With<Order>)>>,
    mut state: ResMut<SecurityAsks>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let Some(db) = db else {
        return;
    };
    if !shift.as_deref().is_some_and(|shift| shift.accepting_orders) {
        return;
    }
    if state
        .first_aid
        .is_some_and(|officer| asking.contains(officer))
    {
        return;
    }
    state.first_aid = None;
    let now = time.elapsed_secs();
    let Some((name, role, need)) = residents
        .iter()
        .filter(|(_, member, body, blood, ..)| {
            member.role == "Security"
                && !body.0.collapsed
                && body.0.total() > Units::whole(MINOR_DAMAGE)
                && !crate::crew::wants_medical_attention(body, Some(blood))
        })
        .filter_map(|(_, member, body, blood, ..)| {
            first_aid_need(body, blood).map(|need| (member.name.clone(), member.role.clone(), need))
        })
        .find(|(name, ..)| {
            state
                .first_aid_asked
                .get(name)
                .is_none_or(|at| now - at >= FIRST_AID_COOLDOWN)
                && intake.available(name)
        })
    else {
        return;
    };
    let mut retry = Timer::from_seconds(0.0, TimerMode::Once);
    let Some(context) = intake.admit(
        crate::order_intake::RequestSource::Personal,
        &name,
        &mut retry,
        false,
    ) else {
        return;
    };
    let Some(officer) =
        crate::crew::recall_resident_for_order(&mut commands, &mut residents, &name, &role, 0.0)
    else {
        intake.cancel_admission(&name);
        return;
    };
    let symptom = match need {
        Need::Burns => "Got singed on patrol",
        Need::Poisoning => "Something I touched on patrol isn't sitting right",
        Need::Breathing => "Can't quite catch my breath since patrol",
        Need::Concussion => "Walked into a door. Twice",
        Need::Bleeding | Need::Allergy => "Took a knock on duty and it won't stop bleeding",
    };
    let remedy = Remedy::Treat(need);
    let reagent = db.reagent(remedy.reference());
    let order = Order {
        reagent,
        specific: false,
        minimum_purity: 0.0,
        amount: crate::orders::deliverable_amount(&db, reagent, Units::whole(REMEDY_UNITS)),
        plea: format!("{symptom}. Don't tell Medical, they'll write me up. Got anything for it?"),
        patience: PATIENCE,
        waited: 0.0,
        remedy: Some(remedy),
        preferred_form: None,
    };
    commands
        .entity(officer)
        .insert(PendingOrder::new(order, context));
    state.first_aid = Some(officer);
    state.first_aid_asked.insert(name, now);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the schedule, which is where two of a system's own parameters
    /// that clash (B0001) would panic: a clash no build or other test sees.
    #[test]
    fn the_schedule_builds_without_query_conflicts() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((ask_for_security, receive_security,));
        schedule.initialize(&mut world).unwrap();
    }

    fn db() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<DepartmentSupplies>()
            .init_resource::<SecurityAsks>()
            .add_message::<DeliveryReceipt>()
            .add_systems(Update, receive_security);
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .restore(&HashMap::from([(Department::Security, 0.1)]));
        app
    }

    fn deliver(app: &mut App, key: &str, request: &str) {
        let accepted = {
            let db = app.world().resource::<ChemDb>();
            let mut solution = Solution::unbounded();
            let _ = solution.add(db.reagents.id_of(key).unwrap(), Units::whole(REMEDY_UNITS));
            solution
        };
        app.world_mut().write_message(DeliveryReceipt {
            id: 1,
            recipient: "Patrol Officer Dlamini".into(),
            supplier: None,
            accepted,
            claimed_label: String::new(),
            request: request.into(),
            report: None,
        });
        app.update();
    }

    fn kit(app: &App) -> f32 {
        app.world()
            .resource::<DepartmentSupplies>()
            .level(Department::Security)
    }

    /// Falsified by refilling on any receipt, or never.
    #[test]
    fn only_what_subdues_restocks_the_kit() {
        let mut app = app();
        deliver(&mut app, "water", KIT_REQUEST);
        assert!((kit(&app) - 0.1).abs() < 1e-5, "water holds nobody");
        deliver(&mut app, "flash_powder", KIT_REQUEST);
        let restocked = 0.1 + REMEDY_UNITS as f32 * super::super::supply::STOCK_PER_UNIT;
        assert!(
            (kit(&app) - restocked).abs() < 1e-5,
            "a full ask restocks one order's worth"
        );
        assert_eq!(app.world().resource::<SecurityAsks>().kit(), "flash_powder");
        deliver(&mut app, "pax", "engineering:engineering.asset.breaker");
        assert!((kit(&app) - restocked).abs() < 1e-5, "someone else's receipt");
    }

    /// Falsified by filing a trace's report as a find, or not at all.
    #[test]
    fn a_report_handed_back_for_a_spy_trace_files_its_finding() {
        let mut app = app();
        app.insert_resource(crate::security_case::SecurityCaseState {
            traces: ron::from_str(
                "[(id:42,campaign:(9),sample:17,at:(0.0,0.0,0.0),collected:true,delivered:true,finding:None,retry_left:0.0,next_revision:3)]",
            )
            .unwrap(),
            ..Default::default()
        });
        let waiting = |app: &App| {
            crate::security_case::traces_awaiting_analysis(
                app.world()
                    .resource::<crate::security_case::SecurityCaseState>(),
            )
        };
        assert_eq!(waiting(&app).len(), 1, "the counter asks for it");

        let report = {
            let db = app.world().resource::<ChemDb>();
            let mut swab = Solution::unbounded();
            let _ = swab.add(db.reagent("space_lube"), Units::whole(5));
            crate::analysis_reports::AnalysisReport::measure(&swab, db, 17, 30.0, Some(42))
        };
        app.world_mut().write_message(DeliveryReceipt {
            id: 1,
            recipient: "Officer Reyes".into(),
            supplier: None,
            accepted: Solution::unbounded(),
            claimed_label: String::new(),
            request: analysis_request(17),
            report: Some(report),
        });
        app.update();
        assert!(waiting(&app).is_empty(), "filed, so no longer asked for");
        assert!(app
            .world()
            .resource::<crate::security_case::SecurityCaseState>()
            .traces[0]
            .finding
            .is_some());
    }

    #[test]
    fn a_find_waits_its_turn_and_never_bags_nothing() {
        let db = db();
        let mut finds = SecurityFinds::default();
        let mut sugar = Solution::unbounded();
        let _ = sugar.add(db.reagent("sugar"), Units::whole(5));
        assert!(!finds.offer(0.0, Solution::unbounded(), "nothing"));
        assert!(finds.offer(0.0, sugar.clone(), "sugar"));
        assert!(!finds.offer(1.0, sugar.clone(), "too soon"));
        assert!(finds.offer(FIND_COOLDOWN, sugar.clone(), "second"));
        assert!(
            !finds.offer(FIND_COOLDOWN * 3.0, sugar, "full"),
            "no more than {MAX_FINDS} at once"
        );
    }

    /// Falsified by filing a harmless find, or losing a dangerous one.
    #[test]
    fn a_find_is_filed_on_what_is_really_in_it() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(db());
        let locker = app
            .world_mut()
            .spawn((crate::security_case::CaseLocker, Transform::default()))
            .id();
        let file = |app: &mut App, parts: &[(&str, i32)]| {
            let mut solution = Solution::unbounded();
            for (key, units) in parts {
                let id = app.world().resource::<ChemDb>().reagent(key);
                let _ = solution.add(id, Units::whole(*units));
            }
            let line = app
                .world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          db: Res<ChemDb>,
                          lockers: Query<
                        (Entity, &Transform),
                        With<crate::security_case::CaseLocker>,
                    >| { file_find(&mut commands, &db, &solution, &lockers) },
                )
                .unwrap();
            let filed = app
                .world_mut()
                .query::<&crate::containers::Stored>()
                .iter(app.world())
                .filter(|stored| stored.0 == locker)
                .count();
            (line, filed)
        };
        let (line, filed) = file(&mut app, &[("sugar", 10)]);
        assert!(line.contains("just sugar"), "{line}");
        assert_eq!(filed, 0);
        let (line, filed) = file(&mut app, &[("sugar", 8), ("space_drugs", 2)]);
        assert!(line.starts_with("Space Drugs"), "{line}");
        assert_eq!(filed, 1);
    }
}
