//! Headless order-system soak, for tuning: `cargo order-soak`.
//!
//! Runs the real ordinary and specific generators, the real intake line and
//! the real department-supply model against the live RON files, with a
//! scripted chemist at the counter, and prints what the station asked for.
//! The files are read at run time, so a data edit needs no rebuild. The report
//! also lands in `target/order-soak.txt`.
//!
//! - `ORDER_SOAK_MINUTES`: length of each run (default 60).
//! - `ORDER_SOAK_SEED`: first seed (default 1). The same seed gives the same
//!   report, so a before/after comparison measures the change, not the dice.
//! - `ORDER_SOAK_RUNS`: seeds per scenario, pooled (default 3).
//! - `ORDER_SOAK_SWEEP=1`: instead of the scenarios, a grid of chemist speed
//!   against accuracy for a new career: what kind of chemist the tuning asks for.
//!
//! Each scenario compares crew use alone with crew use plus the production
//! director, using identical seeds and scripted Botany and Cargo jobs. The
//! emergency scenario holds an urgent lease during
//! minutes 10-13 and 25-29; its chemist pauses routine work in those windows.
//!
//! Not covered: orders raised by station events (Medical cases, Engineering
//! washes, addiction, antagonists, crisis), which need bodies, nav and the
//! map; the forecast, so theme boosts never apply; and lab inventory, so
//! anything that needs produce on hand never counts as makeable.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

use chem_sim::ChemData;

use super::*;
use crate::arc::director::{
    install_soak_director, install_soak_stock_consumption, pilot_restock_open,
    stock_pacing_diagnostics, DirectorDecisions, PressureLeases,
};
use crate::arc::CampaignId;
use crate::instability::StabilityEvent;
use crate::order_intake::{
    clear_frame_reservations, AwaitingConversation, IntakeState, PendingOrder, RequestSource,
    GREETING_SECONDS, WAITING_LIMIT,
};
use crate::utility_ai::{
    supply::{mark_offline_reserves, run_supplies, PilotStock, PilotStockActivity, STOCK_PER_UNIT},
    BotanyWorkState, DepartmentProblemDirector, DepartmentSupplies, StockLevel,
};

const STEP_SECONDS: f32 = 0.25;

/// The player, reduced to three numbers.
#[derive(Clone, Copy)]
struct Bot {
    /// Seconds before a waiting visitor is spoken to and their order accepted.
    greet: f32,
    /// Seconds to make one batch, rolled per batch. One at a time: department
    /// orders oldest first, then personal ones.
    brew: (f32, f32),
    /// Chance a finished batch is right. A miss resolves as `Wrong`.
    success: f64,
}

struct Scenario {
    name: &'static str,
    /// Every recipe known and every request unlocked from the start.
    veteran: bool,
    /// `None`: nobody ever comes to the window.
    bot: Option<Bot>,
    emergencies: bool,
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "New career, nobody at the counter",
        veteran: false,
        bot: None,
        emergencies: false,
    },
    Scenario {
        name: "New career, steady chemist",
        veteran: false,
        bot: Some(Bot {
            greet: 20.0,
            brew: (60.0, 150.0),
            success: 0.85,
        }),
        emergencies: false,
    },
    Scenario {
        name: "Veteran (all recipes), fast chemist",
        veteran: true,
        bot: Some(Bot {
            greet: 10.0,
            brew: (40.0, 90.0),
            success: 0.95,
        }),
        emergencies: false,
    },
    Scenario {
        name: "Veteran fast chemist, scripted emergencies",
        veteran: true,
        bot: Some(Bot {
            greet: 10.0,
            brew: (40.0, 90.0),
            success: 0.95,
        }),
        emergencies: true,
    },
];

struct Job {
    entity: Entity,
    /// What `accept_orders` puts on the requester once they are heard.
    accepted_as: (Order, crate::order_intake::RequestContext),
    name: String,
    role: String,
    reagent: ReagentId,
    category: Option<Category>,
    specific: bool,
    development: bool,
    personal: bool,
    patience: f32,
    arrived: f32,
    accepted: Option<f32>,
}

#[derive(Resource)]
struct Soak {
    bot: Option<Bot>,
    jobs: VecDeque<Job>,
    /// The order being made, when it is done, and whether it comes out right.
    working: Option<(Entity, f32, bool)>,
    rng: rand::rngs::StdRng,
    tally: Tally,
    adaptive: bool,
    emergencies: bool,
}

/// Everything counted, pooled over every run of one scenario.
#[derive(Default)]
struct Tally {
    runs: u32,
    seconds: f32,
    departments: BTreeMap<String, DeptRow>,
    people: BTreeMap<String, PersonRow>,
    reagents: BTreeMap<String, ReagentRow>,
    categories: BTreeMap<String, u32>,
    sources: BTreeMap<String, u32>,
    amounts: BTreeMap<u32, u32>,
    patience: Vec<f32>,
    gaps: Vec<f32>,
    last_arrival: Option<f32>,
    /// Department orders only: arrival to a correct hand-over.
    served: Vec<f32>,
    development: u32,
    succeeded: u32,
    line_full_seconds: f32,
    asking_seconds: f32,
    asking_max: usize,
    /// Department orders open, waiting to be heard or accepted.
    open_seconds: f32,
    open_max: usize,
    routine_gaps: Vec<f32>,
    last_routine_arrival: Option<f32>,
    idle_seconds: f32,
    idle_for: f32,
    idle_gaps: Vec<f32>,
    multiplier_seconds: f32,
    multiplier_min: Option<f32>,
    multiplier_max: f32,
    modes: BTreeMap<String, f32>,
    emergency_seconds: f32,
    emergency_multiplier_seconds: f32,
    stock_use: [PilotStockActivity; 2],
}

struct DeptRow {
    asked: u32,
    specific: u32,
    units: f32,
    success: u32,
    wrong: u32,
    expired: u32,
    unheard: u32,
    level_min: f32,
    level_seconds: f32,
    low_seconds: f32,
    out_seconds: f32,
    standing: i32,
}

impl Default for DeptRow {
    fn default() -> Self {
        Self {
            asked: 0,
            specific: 0,
            units: 0.0,
            success: 0,
            wrong: 0,
            expired: 0,
            unheard: 0,
            level_min: 1.0,
            level_seconds: 0.0,
            low_seconds: 0.0,
            out_seconds: 0.0,
            standing: 0,
        }
    }
}

/// One crew member's personal asks, and where they ended up with the chemist.
#[derive(Default)]
struct PersonRow {
    role: String,
    asked: u32,
    ok: u32,
    failed: u32,
    unheard: u32,
    standing: i32,
}

#[derive(Default)]
struct ReagentRow {
    category: String,
    asked: u32,
    specific: u32,
    development: u32,
    personal: u32,
    first: f32,
    departments: BTreeMap<String, u32>,
}

impl Tally {
    fn department(&mut self, role: &str) -> &mut DeptRow {
        self.departments.entry(role.to_string()).or_default()
    }

    fn person(&mut self, name: &str, role: &str) -> &mut PersonRow {
        self.people
            .entry(name.to_string())
            .or_insert_with(|| PersonRow {
                role: role.to_string(),
                ..default()
            })
    }
}

fn category_label(category: Option<Category>) -> String {
    category.map_or("(none)", |c| c.label()).to_string()
}

#[allow(clippy::too_many_arguments)]
fn soak_chemist(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    mut soak: ResMut<Soak>,
    mut shift: ResMut<Shift>,
    supplies: Res<DepartmentSupplies>,
    arrivals: Query<
        (Entity, &CrewMember, &PendingOrder, Has<DevelopmentOrder>),
        Added<PendingOrder>,
    >,
    mut resolved: MessageWriter<OrderResolved>,
) {
    let now = time.elapsed_secs();
    let dt = time.delta_secs();
    // `instability` keeps this in the game; the difficulty tier reads it.
    shift.station_age_seconds = now as u32;
    let soak = &mut *soak;
    let urgent = soak.emergencies && emergency_window(now);
    if urgent {
        if let Some((_, done_at, _)) = &mut soak.working {
            *done_at += dt;
        }
    }

    for (entity, member, pending, development) in &arrivals {
        let order = &pending.order;
        let personal = pending.context.source == RequestSource::Personal;
        let category = reference_category(&db, order.reagent);
        let tally = &mut soak.tally;
        if personal {
            tally.person(&member.name, &member.role).asked += 1;
        } else {
            let row = tally.department(&member.role);
            row.asked += 1;
            row.specific += order.specific as u32;
            row.units += order.amount.as_f32();
        }
        let reagent = tally
            .reagents
            .entry(db.reagents.get(order.reagent).name.clone())
            .or_insert_with(|| ReagentRow {
                category: category_label(category),
                first: now,
                ..default()
            });
        reagent.first = reagent.first.min(now);
        reagent.asked += 1;
        reagent.specific += order.specific as u32;
        reagent.development += development as u32;
        reagent.personal += personal as u32;
        *reagent.departments.entry(member.role.clone()).or_default() += 1;
        *tally
            .categories
            .entry(category_label(category))
            .or_default() += 1;
        *tally
            .sources
            .entry(format!("{:?}", pending.context.source))
            .or_default() += 1;
        *tally
            .amounts
            .entry(order.amount.as_f32().round() as u32)
            .or_default() += 1;
        tally.patience.push(order.patience);
        if let Some(last) = tally.last_arrival.replace(now) {
            tally.gaps.push(now - last);
        }
        tally.development += development as u32;
        if !personal && !development {
            if let Some(last) = tally.last_routine_arrival.replace(now) {
                tally.routine_gaps.push(now - last);
            }
        }
        soak.jobs.push_back(Job {
            entity,
            accepted_as: (order.clone(), pending.context),
            name: member.name.clone(),
            role: member.role.clone(),
            reagent: order.reagent,
            category,
            specific: order.specific,
            development,
            personal,
            patience: order.patience,
            arrived: now,
            accepted: None,
        });
    }

    // A good batch fills every accepted order it satisfies, as a real one
    // would: the same reagent, or the same category when neither is exact.
    // A bad one is handed over once, to the order it was made for.
    let batch = soak
        .working
        .filter(|(_, done_at, _)| now >= *done_at)
        .and_then(|(entity, _, right)| {
            let job = soak.jobs.iter().find(|job| job.entity == entity)?;
            Some((entity, right, job.reagent, job.category, job.specific))
        });
    let served = |job: &Job| {
        batch.is_some_and(|(entity, right, reagent, category, specific)| {
            job.entity == entity
                || (right
                    && (job.reagent == reagent
                        || (!specific
                            && !job.specific
                            && category.is_some()
                            && job.category == category)))
        })
    };
    let mut kept = VecDeque::new();
    for mut job in std::mem::take(&mut soak.jobs) {
        let outcome = match job.accepted {
            None if !urgent && soak.bot.is_some_and(|bot| now - job.arrived >= bot.greet) => {
                job.accepted = Some(now);
                commands
                    .entity(job.entity)
                    .remove::<(PendingOrder, AwaitingConversation)>()
                    .insert(job.accepted_as.clone());
                None
            }
            None if now - job.arrived >= GREETING_SECONDS => {
                // As `order_intake::update_pending`: they give up unheard,
                // which costs nothing for a personal ask.
                if job.personal {
                    soak.tally.person(&job.name, &job.role).unheard += 1;
                } else {
                    soak.tally.department(&job.role).unheard += 1;
                    shift.adjust_npc(&job.name, -1);
                }
                commands.entity(job.entity).despawn();
                continue;
            }
            Some(_) if served(&job) => Some(if batch.is_some_and(|(_, right, ..)| right) {
                Outcome::Success
            } else {
                Outcome::Wrong
            }),
            Some(at) if now - at >= job.patience => Some(Outcome::Expired),
            _ => None,
        };
        let Some(outcome) = outcome else {
            kept.push_back(job);
            continue;
        };
        if job.personal {
            let row = soak.tally.person(&job.name, &job.role);
            if outcome == Outcome::Success {
                row.ok += 1;
            } else {
                row.failed += 1;
            }
        } else {
            let row = soak.tally.department(&job.role);
            match outcome {
                Outcome::Success => row.success += 1,
                Outcome::Expired => row.expired += 1,
                _ => row.wrong += 1,
            }
            if outcome == Outcome::Success {
                soak.tally.served.push(now - job.arrived);
            }
        }
        if outcome == Outcome::Success {
            shift.succeeded += 1;
        }
        // As `orders::adjust_for_role`.
        if let Some(at) = job.accepted {
            let delta = reputation_delta(outcome, now - at, job.patience, 1);
            if job.personal {
                shift.adjust_npc(&job.name, delta);
            } else if let Some(department) = Department::from_role(&job.role) {
                shift.adjust(department, delta);
            }
        }
        if soak
            .working
            .is_some_and(|(entity, ..)| entity == job.entity)
        {
            soak.working = None;
        }
        resolved.write(OrderResolved {
            name: job.name,
            role: job.role,
            reagent: Some(job.reagent),
            category: job.category,
            outcome,
            kind: if job.personal {
                OrderKind::Personal
            } else {
                OrderKind::Normal
            },
            quality: None,
            development: job.development,
            campaign: None,
            counter_step: None,
        });
        commands.entity(job.entity).despawn();
    }
    soak.jobs = kept;

    if let (false, None, Some(bot)) = (urgent, soak.working, soak.bot) {
        // Department work first: `min_by_key` keeps the oldest of equals.
        let next = soak
            .jobs
            .iter()
            .filter(|job| job.accepted.is_some())
            .min_by_key(|job| job.personal)
            .map(|job| job.entity);
        if let Some(entity) = next {
            soak.working = Some((
                entity,
                now + soak.rng.random_range(bot.brew.0..=bot.brew.1),
                soak.rng.random_bool(bot.success),
            ));
        }
    }

    let mut asking = 0;
    for department in Department::ALL {
        let open = soak
            .jobs
            .iter()
            .filter(|job| !job.personal && job.role == department.label())
            .count();
        asking += supplies.asking(department, open) as usize;
        let level = supplies.level(department);
        let row = soak.tally.department(department.label());
        row.level_min = row.level_min.min(level);
        row.level_seconds += level * dt;
        match supplies.reading(department) {
            StockLevel::Low => row.low_seconds += dt,
            StockLevel::Out => row.out_seconds += dt,
            StockLevel::Stocked => {}
        }
    }
    let waiting = soak.jobs.iter().filter(|j| j.accepted.is_none()).count();
    let open = soak.jobs.iter().filter(|j| !j.personal).count();
    let tally = &mut soak.tally;
    if waiting >= WAITING_LIMIT {
        tally.line_full_seconds += dt;
    }
    tally.asking_max = tally.asking_max.max(asking);
    tally.asking_seconds += asking as f32 * dt;
    tally.open_max = tally.open_max.max(open);
    tally.open_seconds += open as f32 * dt;
    let routine = soak
        .jobs
        .iter()
        .filter(|job| !job.personal && !job.development)
        .count();
    if routine == 0 {
        tally.idle_seconds += dt;
        tally.idle_for += dt;
    } else if tally.idle_for > 0.0 {
        tally.idle_gaps.push(std::mem::take(&mut tally.idle_for));
    }
}

fn emergency_window(now: f32) -> bool {
    (600.0..780.0).contains(&now) || (1500.0..1740.0).contains(&now)
}

fn scripted_emergencies(time: Res<Time>, soak: Res<Soak>, mut leases: ResMut<PressureLeases>) {
    leases.set(
        CampaignId(u64::MAX),
        soak.emergencies && emergency_window(time.elapsed_secs()),
    );
}

fn sample_pacing(world: &mut World) {
    let time = world.resource::<Time>();
    let (now, dt) = (time.elapsed_secs(), time.delta_secs());
    let soak = world.resource::<Soak>();
    let urgent = soak.emergencies && emergency_window(now);
    let (mode, multiplier) = if soak.adaptive {
        stock_pacing_diagnostics(world)
    } else {
        ("constant", 1.0)
    };
    let mut soak = world.resource_mut::<Soak>();
    let tally = &mut soak.tally;
    tally.multiplier_seconds += multiplier * dt;
    tally.multiplier_min = Some(
        tally
            .multiplier_min
            .map_or(multiplier, |old| old.min(multiplier)),
    );
    tally.multiplier_max = tally.multiplier_max.max(multiplier);
    *tally.modes.entry(mode.to_string()).or_default() += dt;
    if urgent {
        tally.emergency_seconds += dt;
        tally.emergency_multiplier_seconds += multiplier * dt;
    }
}

fn script_pilot_jobs(
    time: Res<Time>,
    shift: Res<Shift>,
    mut supplies: ResMut<DepartmentSupplies>,
    mut next_job: Local<[f32; 2]>,
) {
    if !pilot_restock_open(&shift) {
        return;
    }
    let now = time.elapsed_secs();
    for (pilot, interval) in [
        (PilotStock::Fertiliser, 90.0),
        (PilotStock::PackingFoam, 120.0),
    ] {
        if supplies.pilot_available(pilot) != Some(true) || now < next_job[pilot.index()] {
            continue;
        }
        next_job[pilot.index()] = now + interval;
        let (department, class) = pilot.category();
        match pilot {
            PilotStock::Fertiliser => {
                supplies.draw(department, STOCK_PER_UNIT);
            }
            PilotStock::PackingFoam => {
                supplies.use_class(department, class);
            }
        }
    }
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn chem_data() -> ChemData {
    ChemData::from_ron(
        &read("assets/data/chem.reagents.ron"),
        &read("assets/data/chem.reactions.ron"),
    )
    .expect("chem data should parse")
}

fn order_config() -> OrderConfig {
    ron::from_str(&read("assets/data/station.orders.ron")).expect("station.orders.ron should parse")
}

fn crew() -> Vec<CrewDef> {
    ron::from_str(&read("assets/data/station.crew.ron")).expect("station.crew.ron should parse")
}

fn knowledge(data: &ChemData, veteran: bool) -> Knowledge {
    let mut knowledge = Knowledge::new(data);
    if veteran {
        for reaction in data.reactions.iter() {
            knowledge.learn(reaction.id);
        }
    }
    knowledge
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// Which requests the content can ever produce, before any simulation.
fn content_check() -> String {
    let db = ChemDb(chem_data());
    let data = &db.0;
    let config = order_config();
    let starter = knowledge(data, false);
    let veteran = knowledge(data, true);
    let now = starter.available_reagents_with_inventory(data, []);
    let next = starter.development_reagents_with_inventory(data, []);
    let ever = veteran.available_reagents_with_inventory(data, []);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "== Request pool: {} requests, {} recipes known at start ==",
        config.requests.len(),
        starter.known_count()
    );
    let _ = writeln!(
        out,
        "{:<26} {:<22} {:>5} {:>7} {:>5} {:>4}  status",
        "reagent", "category", "succ", "recipes", "exact", "pers"
    );
    for request in &config.requests {
        let id = data.reagents.id_of(&request.reagent);
        let status = match id {
            None => "UNKNOWN REAGENT (content bug)".to_string(),
            Some(id) if !ever.contains(&id) => {
                "NEVER makeable, even with every recipe (needs produce on hand?)".to_string()
            }
            Some(id) => {
                let gates = request.minimum_successes > 0
                    || request.minimum_recipes_known > starter.known_count();
                match (now.contains(&id), next.contains(&id), gates) {
                    (true, _, false) => "in pool from the start".to_string(),
                    (true, _, true) => "makeable at start, gated by successes/recipes".to_string(),
                    (false, true, _) => "one recipe away (development order)".to_string(),
                    _ => "needs recipes the player has to discover".to_string(),
                }
            }
        };
        let category = category_label(id.and_then(|id| reference_category(&db, id)));
        let _ = writeln!(
            out,
            "{:<26} {:<22} {:>5} {:>7} {:>5} {:>4}  {status}",
            request.reagent,
            category,
            request.minimum_successes,
            request.minimum_recipes_known,
            if request.exact { "yes" } else { "" },
            if request.personal { "yes" } else { "" },
        );
    }

    let mut roles: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for member in crew() {
        roles.entry(member.role).or_default().push(member.name);
    }
    let _ = writeln!(out, "\n== Crew who can come to the window ==");
    for (role, names) in &roles {
        let flag = if Department::from_role(role).is_none() {
            "  (no department: never weighted by supply)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{role:<12} {:>2}  {}{flag}",
            names.len(),
            names.join(", ")
        );
    }
    out
}

/// One seeded run, pooled into `tally`.
fn run_once(
    bot: Option<Bot>,
    veteran: bool,
    minutes: f32,
    seed: u64,
    adaptive: bool,
    emergencies: bool,
    tally: &mut Tally,
) {
    use rand::SeedableRng;
    let rng =
        |salt: u64| rand::rngs::StdRng::seed_from_u64(seed.wrapping_mul(31).wrapping_add(salt));
    let data = chem_data();
    let knowledge = knowledge(&data, veteran);
    let config = order_config();
    let mut shift = Shift {
        accepting_orders: true,
        ..default()
    };
    if veteran {
        shift.succeeded = config
            .requests
            .iter()
            .map(|r| r.minimum_successes)
            .max()
            .unwrap_or(0);
    }
    let start_successes = shift.succeeded;
    tally.last_arrival = None;
    tally.last_routine_arrival = None;
    tally.idle_for = 0.0;

    let mut app = App::new();
    app.insert_resource(ChemDb(data))
        .insert_resource(knowledge)
        .insert_resource(StationData {
            crew: crew(),
            config,
        })
        .insert_resource(shift)
        .insert_resource(OrderRng(rng(1)))
        .insert_resource(DepartmentSupplies::fresh(&mut rng(2)))
        .insert_resource(Soak {
            bot,
            jobs: VecDeque::new(),
            working: None,
            rng: rng(3),
            tally: std::mem::take(tally),
            adaptive,
            emergencies,
        })
        .init_resource::<Time>()
        .init_resource::<Time<Virtual>>()
        .init_resource::<PressureLeases>()
        .init_resource::<RadioLog>()
        .init_resource::<IntakeState>()
        .init_resource::<DepartmentProblemDirector>()
        .init_resource::<BotanyWorkState>()
        .insert_resource(crate::lab::MapReady)
        .add_message::<OrderResolved>()
        .add_message::<StabilityEvent>()
        .add_systems(PreUpdate, clear_frame_reservations)
        .add_systems(
            Update,
            (
                generate_orders,
                generate_specific_orders,
                soak_chemist,
                scripted_emergencies,
            )
                .chain()
                .before(DirectorDecisions),
        )
        .add_systems(
            Update,
            (
                mark_offline_reserves,
                script_pilot_jobs,
                run_supplies,
                sample_pacing,
            )
                .chain()
                .after(DirectorDecisions),
        );
    if adaptive {
        install_soak_director(&mut app);
        install_soak_stock_consumption(&mut app);
    }
    let world = app.world_mut();
    world.spawn(Chemist {
        client: ClientId::Server,
    });
    let shift = world.resource::<Shift>().clone();
    let mut commands = world.commands();
    arm_arrival_clocks(&mut commands, &order_config(), &shift, &mut rng(4));
    world.flush();

    let frames = (minutes * 60.0 / STEP_SECONDS) as usize;
    for _ in 0..frames {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(STEP_SECONDS));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .advance_by(std::time::Duration::from_secs_f32(STEP_SECONDS));
        app.update();
    }

    let world = app.world_mut();
    let shift = world.resource::<Shift>().clone();
    let crew = world.resource::<StationData>().crew.clone();
    *tally = std::mem::take(&mut world.resource_mut::<Soak>().tally);
    let supplies = world.resource::<DepartmentSupplies>();
    for pilot in PilotStock::ALL {
        let usage = supplies.pilot_activity(pilot);
        let total = &mut tally.stock_use[pilot.index()];
        total.crew += usage.crew;
        total.director += usage.director;
    }
    if tally.idle_for > 0.0 {
        tally.idle_gaps.push(std::mem::take(&mut tally.idle_for));
    }
    tally.runs += 1;
    tally.seconds += minutes * 60.0;
    tally.succeeded += shift.succeeded - start_successes;
    for department in Department::ALL {
        tally.department(department.label()).standing += shift.standing(department);
    }
    for member in &crew {
        tally.person(&member.name, &member.role).standing += shift.npc_standing(&member.name);
    }
}

fn stats(values: &[f32]) -> String {
    if values.is_empty() {
        return "-".into();
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mean = sorted.iter().sum::<f32>() / sorted.len() as f32;
    format!(
        "min {:.0}s  median {:.0}s  mean {:.0}s  max {:.0}s",
        sorted[0],
        sorted[sorted.len() / 2],
        mean,
        sorted[sorted.len() - 1]
    )
}

fn percent(part: f32, whole: f32) -> String {
    if whole <= 0.0 {
        "-".into()
    } else {
        format!("{:.0}%", 100.0 * part / whole)
    }
}

fn report(name: &str, tally: &Tally) -> String {
    let seconds = tally.seconds;
    let minutes = seconds / 60.0;
    let runs = tally.runs.max(1) as f32;
    let department_total: u32 = tally.departments.values().map(|row| row.asked).sum();
    let personal_total: u32 = tally.people.values().map(|row| row.asked).sum();
    let total = department_total + personal_total;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n\n######## {name} ({:.0} min x {} runs) ########",
        minutes / runs,
        tally.runs
    );
    let _ = writeln!(
        out,
        "department orders {:.2}/min, personal {:.2}/min, {} development; {:.1} successes per run",
        department_total as f32 / minutes,
        personal_total as f32 / minutes,
        tally.development,
        tally.succeeded as f32 / runs
    );
    let _ = writeln!(
        out,
        "departments asking: mean {:.1}, max {}; department orders open: mean {:.1}, max {}",
        tally.asking_seconds / seconds,
        tally.asking_max,
        tally.open_seconds / seconds,
        tally.open_max
    );
    let _ = writeln!(out, "gap between arrivals: {}", stats(&tally.gaps));
    let _ = writeln!(out, "patience:             {}", stats(&tally.patience));
    let _ = writeln!(out, "arrival to served:    {}", stats(&tally.served));
    let _ = writeln!(out, "routine arrival gap:  {}", stats(&tally.routine_gaps));
    let _ = writeln!(
        out,
        "no required requests: {} of the time; stretches: {}",
        percent(tally.idle_seconds, seconds),
        stats(&tally.idle_gaps)
    );
    let _ = writeln!(
        out,
        "restock retry multiplier: mean {:.3}x, min {:.3}x, max {:.3}x",
        tally.multiplier_seconds / seconds,
        tally.multiplier_min.unwrap_or(1.0),
        tally.multiplier_max
    );
    for pilot in PilotStock::ALL {
        let (department, class) = pilot.category();
        let used = tally.stock_use[pilot.index()];
        let scale = f64::from(Units::SCALE) * f64::from(tally.runs.max(1));
        let _ = writeln!(
            out,
            "{} {} per run: {:.2}u crew, {:.2}u director",
            department.label(),
            crate::utility_ai::supply::class_name(class),
            used.crew as f64 / scale,
            used.director as f64 / scale,
        );
    }
    let modes: Vec<_> = tally
        .modes
        .iter()
        .map(|(mode, time)| format!("{mode} {}", percent(*time, seconds)))
        .collect();
    let _ = writeln!(out, "director modes: {}", modes.join(", "));
    if tally.emergency_seconds > 0.0 {
        let _ = writeln!(
            out,
            "scripted urgent phases: {:.0}s per run, mean retry multiplier {:.3}x",
            tally.emergency_seconds / runs,
            tally.emergency_multiplier_seconds / tally.emergency_seconds
        );
    }
    let _ = writeln!(
        out,
        "waiting line full ({WAITING_LIMIT}) {} of the time",
        percent(tally.line_full_seconds, seconds),
    );

    let _ = writeln!(out, "\n-- Department orders --");
    let _ = writeln!(
        out,
        "{:<12} {:>5} {:>5} {:>6} {:>5} {:>5} {:>5} {:>7} | {:>6} {:>6} {:>5} {:>5} {:>8}",
        "dept",
        "asked",
        "share",
        "units",
        "ok",
        "wrong",
        "exp",
        "unheard",
        "supply",
        "min",
        "low",
        "out",
        "standing"
    );
    for (name, row) in &tally.departments {
        let _ = writeln!(
            out,
            "{:<12} {:>5} {:>5} {:>6.0} {:>5} {:>5} {:>5} {:>7} | {:>6} {:>6} {:>5} {:>5} {:>8.1}",
            name,
            row.asked,
            percent(row.asked as f32, department_total as f32),
            row.units,
            row.success,
            row.wrong,
            row.expired,
            row.unheard,
            percent(row.level_seconds, seconds),
            percent(row.level_min, 1.0),
            percent(row.low_seconds, seconds),
            percent(row.out_seconds, seconds),
            row.standing as f32 / runs,
        );
    }
    let _ = writeln!(
        out,
        "(supply = mean level, min = lowest, low/out = share of the time spent there; standing = mean at the end)"
    );

    let _ = writeln!(
        out,
        "\n-- People: personal asks, and standing at the end --"
    );
    let _ = writeln!(
        out,
        "{:<24} {:<12} {:>5} {:>5} {:>6} {:>7} {:>8}",
        "name", "role", "asked", "ok", "failed", "unheard", "standing"
    );
    for (name, row) in &tally.people {
        let _ = writeln!(
            out,
            "{:<24} {:<12} {:>5} {:>5} {:>6} {:>7} {:>8.1}",
            name,
            row.role,
            row.asked,
            row.ok,
            row.failed,
            row.unheard,
            row.standing as f32 / runs
        );
    }

    let _ = writeln!(out, "\n-- By reagent --");
    let _ = writeln!(
        out,
        "{:<26} {:<22} {:>5} {:>5} {:>4} {:>4} {:>6}  asked by",
        "reagent", "category", "asked", "exact", "dev", "pers", "first"
    );
    let mut reagents: Vec<_> = tally.reagents.iter().collect();
    reagents.sort_by_key(|(_, row)| std::cmp::Reverse(row.asked));
    for (name, row) in reagents {
        let departments: Vec<String> = row
            .departments
            .iter()
            .map(|(d, n)| format!("{d} {n}"))
            .collect();
        let _ = writeln!(
            out,
            "{:<26} {:<22} {:>5} {:>5} {:>4} {:>4} {:>5.0}m  {}",
            name,
            row.category,
            row.asked,
            row.specific,
            row.development,
            row.personal,
            row.first / 60.0,
            departments.join(", ")
        );
    }

    let _ = writeln!(out, "\n-- By category --");
    for (category, count) in &tally.categories {
        let _ = writeln!(
            out,
            "{category:<22} {count:>5}  {}",
            percent(*count as f32, total as f32)
        );
    }
    let _ = writeln!(out, "\n-- By source --");
    for (source, count) in &tally.sources {
        let _ = writeln!(out, "{source:<14} {count:>5}");
    }
    let _ = writeln!(out, "\n-- Amounts asked (units: orders) --");
    let amounts: Vec<String> = tally
        .amounts
        .iter()
        .map(|(u, n)| format!("{u}u: {n}"))
        .collect();
    let _ = writeln!(out, "{}", amounts.join("   "));
    out
}

/// A new career against a grid of chemists: what this tuning asks of one.
fn sweep(minutes: f32, seed: u64, runs: u32) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "== Chemist sweep: new career, {minutes:.0} min x {runs} runs per cell ==\n\
         brew = mean seconds per batch (+-40%); good = correct department deliveries\n"
    );
    let _ = writeln!(
        out,
        "{:>5} {:>7} | {:>9} {:>8} {:>8} {:>7} {:>7} {:>8}",
        "brew", "success", "dept/min", "good/min", "expired", "out", "pers/min", "standing"
    );
    for adaptive in [false, true] {
        let _ = writeln!(
            out,
            "\n{} drain",
            if adaptive { "Director" } else { "Constant 1x" }
        );
        for brew in [30.0, 60.0, 90.0, 120.0] {
            for success in [0.75, 0.9, 0.97] {
                let bot = Bot {
                    greet: 15.0,
                    brew: (brew * 0.6, brew * 1.4),
                    success,
                };
                let mut tally = Tally::default();
                for run in 0..runs {
                    run_once(
                        Some(bot),
                        false,
                        minutes,
                        seed + run as u64,
                        adaptive,
                        false,
                        &mut tally,
                    );
                }
                let minutes = tally.seconds / 60.0;
                let rows = tally.departments.values();
                let asked: u32 = rows.clone().map(|row| row.asked).sum();
                let good: u32 = rows.clone().map(|row| row.success).sum();
                let expired: u32 = rows.clone().map(|row| row.expired).sum();
                let out_seconds: f32 = rows.clone().map(|row| row.out_seconds).sum();
                let standing: i32 = rows.map(|row| row.standing).sum();
                let personal: u32 = tally.people.values().map(|row| row.asked).sum();
                let departments = Department::ALL.len() as f32;
                let _ = writeln!(
                    out,
                    "{:>4.0}s {:>7.2} | {:>9.2} {:>8.2} {:>8} {:>7} {:>7.2} {:>8.1}",
                    brew,
                    success,
                    asked as f32 / minutes,
                    good as f32 / minutes,
                    percent(expired as f32, asked as f32),
                    percent(out_seconds, tally.seconds * departments),
                    personal as f32 / minutes,
                    standing as f32 / (tally.runs as f32 * departments),
                );
            }
        }
    }
    out
}

#[test]
#[ignore = "a tuning report, not a check: run with `cargo order-soak`"]
fn order_soak() {
    let minutes = env("ORDER_SOAK_MINUTES", 60.0);
    let seed = env("ORDER_SOAK_SEED", 1u64);
    let runs = env("ORDER_SOAK_RUNS", 3u32).max(1);
    let out = if env("ORDER_SOAK_SWEEP", 0u8) != 0 {
        sweep(minutes, seed, runs)
    } else {
        let mut out = content_check();
        for scenario in SCENARIOS {
            for adaptive in [false, true] {
                let mut tally = Tally::default();
                for run in 0..runs {
                    run_once(
                        scenario.bot,
                        scenario.veteran,
                        minutes,
                        seed + run as u64,
                        adaptive,
                        scenario.emergencies,
                        &mut tally,
                    );
                }
                let name = format!(
                    "{} / {}",
                    scenario.name,
                    if adaptive { "director" } else { "constant 1x" }
                );
                out += &report(&name, &tally);
            }
        }
        out
    };
    print!("{out}");
    let _ = std::fs::write("target/order-soak.txt", &out);
}

#[test]
fn director_soak_restores_routine_demand_and_eases_scripted_emergencies() {
    let bot = Some(Bot {
        greet: 5.0,
        brew: (30.0, 30.0),
        success: 1.0,
    });
    let mut constant = Tally::default();
    let mut adaptive = Tally::default();
    run_once(bot, false, 30.0, 7, false, true, &mut constant);
    run_once(bot, false, 30.0, 7, true, true, &mut adaptive);
    for tally in [&constant, &adaptive] {
        assert!(tally.departments.values().all(|row| row.asked == 0));
    }
    assert_eq!(adaptive.emergency_seconds, 420.0);
    assert_eq!(adaptive.modes["peak"], 420.0);
    assert!(adaptive.modes["relax"] >= 149.0); // The run ends a minute into the second relax.
    assert!(adaptive.emergency_multiplier_seconds / adaptive.emergency_seconds < 0.68);
    assert_eq!(
        constant.emergency_multiplier_seconds / constant.emergency_seconds,
        1.0
    );
    assert_eq!(adaptive.multiplier_min, Some(0.625));
    assert_eq!(adaptive.multiplier_max, 2.0);
    assert!(constant.stock_use.iter().all(|used| used.director == 0));
}
