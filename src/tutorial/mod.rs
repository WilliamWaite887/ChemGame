//! Isolated solo exercises driven by observed gameplay, never by requested actions.
#[cfg(debug_assertions)]
mod book_playtest;
pub(crate) mod first_run;
mod guidance;
mod task;
mod walkthrough;
pub(crate) use task::{GuidePanelHost, TrainingTaskView};
#[cfg(debug_assertions)]
mod lifecycle_playtest;
#[cfg(debug_assertions)]
mod playtest;
#[cfg(test)]
mod tests;
pub(crate) mod ui;
use crate::{
    containers::{Container, ContainerKind, HeldBy, InSlot},
    interaction::InteractionMode,
    machines::{Machine, MachineKind},
    player::LocalPlayer,
    session::SessionKind,
    AppState,
};
use bevy::{ecs::system::SystemState, prelude::*};
use bevy_replicon::prelude::*;
use chem_sim::{Solution, Units};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
pub use ui::pause_controls;
pub const TRAINING_REQUEST_BIT: u64 = 1 << 63;
/// `training_spot` ids `lab.map` must author inside the chemistry department.
/// Actor spots are at body height; item spots sit on the surface.
pub(crate) const REQUIRED_SPOTS: &[&str] = &[
    "instructor",
    "customer",
    "patient",
    "supplies",
    "sample",
    "experiment",
    "cleanup",
];

#[derive(Resource)]
pub struct StartCareer;
#[derive(Resource)]
struct Relaunch(pub String);
#[derive(Resource, Default)]
pub struct TrainingSpots(pub HashMap<String, Transform>);
#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum Actor {
    Instructor,
    Customer,
    Patient,
    Cleanup,
}
#[derive(Component)]
struct MistakeSample;
#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum PracticeSample {
    Ph,
    Thermal,
}

#[derive(Debug, Clone, Deserialize)]
struct Stage {
    goal: Goal,
    objective: String,
    next_action: String,
    explanation: String,
    hints: [String; 3],
    marker: String,
    focus: String,
    article: String,
}
#[derive(Debug, Clone, Deserialize)]
struct Lesson {
    id: String,
    title: String,
    recap: String,
    core: bool,
    stages: Vec<Stage>,
}
#[derive(Resource)]
struct Lessons(Vec<Lesson>);
impl Default for Lessons {
    fn default() -> Self {
        Self(
            ron::from_str(include_str!("../../assets/data/lab.training.ron"))
                .expect("valid training lessons"),
        )
    }
}
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
enum Goal {
    Meet,
    Pickup,
    Select,
    TwoBeakers,
    Terminal,
    Converse,
    Accept,
    Directory,
    Book,
    Batch10,
    Package,
    Inspect,
    Deliver,
    AnalyzeMistake,
    Repair,
    InaprovalineBatch,
    Measured,
    Divided,
    Recombined,
    Printed,
    StaleReport,
    Reanalyzed,
    Warm,
    Cool,
    RemovedWarm,
    PhShift,
    PhReturn,
    Ground,
    Extracted,
    Purified,
    TwoForms,
    Treated,
    Recovered,
    Puddle,
    Residue,
    Clean,
    BenchOpened,
    ControlledBenchBatch,
    BenchCollection,
}
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TrainingProgress {
    pub version: u32,
    pub completed: HashSet<String>,
    pub skipped: HashSet<String>,
    pub resume: Option<String>,
}
#[derive(Resource, Default)]
pub struct Profile(pub TrainingProgress);
impl Profile {
    fn path() -> std::path::PathBuf {
        crate::saves::saves_root().join("training.ron")
    }
    fn load() -> Self {
        let p = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| ron::from_str::<TrainingProgress>(&s).ok())
            .filter(|p| p.version == 1)
            .unwrap_or_default();
        Self(p)
    }
    fn save(&self) {
        let Ok(text) = ron::ser::to_string_pretty(&self.0, default()) else {
            return;
        };
        let path = Self::path();
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                warn!("training progress: {e}");
                return;
            }
        }
        if let Err(e) = std::fs::write(path, text) {
            warn!("training progress: {e}");
        }
    }
}
#[derive(Default)]
struct Evidence {
    goals: HashSet<GoalKey>,
    held: HashSet<Entity>,
    scans: HashMap<u64, crate::analysis_reports::AnalyzerSnapshot>,
    packages: HashSet<Entity>,
    forms: HashSet<ContainerKind>,
    warm: HashSet<Entity>,
    printed: HashSet<u64>,
    initial: HashSet<Entity>,
    deliveries: usize,
    handovers: HashSet<Entity>,
    measured: HashSet<Entity>,
    transferred: HashSet<Entity>,
    ph_sample: Option<Entity>,
    report_sample: Option<Entity>,
    treated: Option<Entity>,
    ground: HashSet<Entity>,
    extracted: HashSet<Entity>,
    clean_requested: bool,
}
// A compact ordered key without making authored Goal part of save or wire formats.
#[derive(Hash, PartialEq, Eq)]
struct GoalKey(u8);
impl Evidence {
    fn set(&mut self, g: Goal) {
        self.goals.insert(GoalKey(g as u8));
    }
    fn has(&self, g: Goal) -> bool {
        self.goals.contains(&GoalKey(g as u8))
    }
}
#[derive(Resource)]
pub struct Runner {
    lesson: String,
    stage: usize,
    epoch: u64,
    ready: bool,
    finished: bool,
    evidence: Evidence,
    hint: usize,
    idle: f32,
    offered: bool,
    expanded: bool,
    revision: u64,
    last_goal_count: usize,
    last_explanation: String,
    feedback: String,
    recap: String,
    recap_left: f32,
    walkthroughs: walkthrough::Walkthroughs,
}
impl Runner {
    fn new(lesson: String) -> Self {
        Self {
            lesson,
            stage: 0,
            epoch: rand::random::<u64>() | TRAINING_REQUEST_BIT,
            ready: false,
            finished: false,
            evidence: default(),
            hint: 0,
            idle: 0.0,
            offered: false,
            expanded: false,
            revision: 0,
            last_goal_count: 0,
            last_explanation: String::new(),
            feedback: String::new(),
            recap: String::new(),
            recap_left: 0.0,
            walkthroughs: default(),
        }
    }
}
#[derive(Message, Clone)]
pub struct DeliveryEvidence {
    pub request: u64,
    pub container: Entity,
    pub kind: ContainerKind,
    pub actual: Solution,
    pub outcome: crate::orders::Outcome,
}

pub struct TutorialPlugin;
impl Plugin for TutorialPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Lessons>()
            .init_resource::<Profile>()
            .init_resource::<TrainingSpots>()
            .init_resource::<first_run::FirstRun>()
            .init_resource::<TrainingTaskView>()
            .init_resource::<guidance::GuidanceState>()
            .add_message::<crate::interaction::observations::ActionCommitted>()
            .add_message::<DeliveryEvidence>()
            .add_systems(Startup, load_profile)
            .add_systems(OnEnter(AppState::FirstRunTraining), first_run::start)
            .add_systems(OnEnter(AppState::Playing), first_run::entered_career)
            .add_systems(Update, relaunch.run_if(in_state(AppState::MainMenu)))
            .add_systems(
                PostUpdate,
                (prepare, observe, advance)
                    .chain()
                    .run_if(in_state(AppState::Playing))
                    .run_if(crate::session::training_session),
            )
            .add_systems(
                Update,
                talk.run_if(in_state(AppState::Playing))
                    .run_if(crate::session::training_session),
            );
        ui::install(app);
        #[cfg(debug_assertions)]
        if std::env::args().any(|a| a == "--tutorial-playtest") {
            playtest::install(app);
        }
        #[cfg(debug_assertions)]
        if std::env::args().any(|a| a == "--textbook-playtest") {
            book_playtest::install(app);
        }
        #[cfg(debug_assertions)]
        if std::env::args().any(|a| a == "--tutorial-lifecycle-playtest") {
            lifecycle_playtest::install(app);
        }
    }
}
fn load_profile(world: &mut World) {
    world.insert_resource(Profile::load());
    first_run::load(world);
}
pub(crate) fn clear_session(world: &mut World) {
    world.remove_resource::<Runner>();
    world.insert_resource(TrainingTaskView::default());
    world.insert_resource(guidance::GuidanceState::default());
    world.insert_resource(TrainingSpots::default());
    // Messages can outlive a state transition. Never let the next exercise (or
    // a new career) consume a previous lab's processing or interaction results.
    fn clear<T: Message>(world: &mut World) {
        if let Some(mut messages) = world.get_resource_mut::<Messages<T>>() {
            messages.clear();
        }
    }
    macro_rules! requests {($($t:ty),* $(,)?)=>{$(clear::<FromClient<$t>>(world);)*};}
    requests!(
        crate::interaction::InteractRequested,
        crate::machines::DispenseRequested,
        crate::machines::AnalyzeRequested,
        crate::machines::PackageRequested,
        crate::machines::PurifyRequested,
        crate::machines::BufferTransferRequested,
        crate::machines::AgitateRequested,
        crate::machines::GrindRequested,
        crate::machines::EjectRequested,
        crate::machines::EmptyRequested,
        crate::machines::TakeRequested,
        crate::machines::SetTargetTemperature,
        crate::machines::SetHeaterPower,
        crate::body::ApplyHeldRequested,
        crate::body::ConsumeRequested,
        crate::order_intake::OpenOrderConversation,
        crate::order_intake::AcceptOrder,
        crate::order_intake::RejectOrder,
        crate::analysis_reports::PrintReportRequested,
        crate::containers::DropRequested,
        crate::containers::MoveItemRequested,
        crate::knowledge::UnlockAllRequested,
        crate::knowledge::BuyHintRequested
    );
    clear::<DeliveryEvidence>(world);
    clear::<crate::interaction::observations::ActionCommitted>(world);
    clear::<crate::machines::ReactionsFired>(world);
    clear::<crate::knowledge::RecipeDiscovered>(world);
    clear::<crate::orders::OrderResolved>(world);
    clear::<crate::chem_world::ChemicalExposure>(world);
}

fn launch(world: &mut World, id: String) {
    world.remove_resource::<crate::saves::SaveSlot>();
    world.remove_resource::<crate::arc::Campaign>();
    world.remove_resource::<crate::arc::CampaignChoice>();
    world.insert_resource(SessionKind::Training);
    world.insert_resource(crate::net::LaunchMode::Singleplayer);
    world.insert_resource(Runner::new(id.clone()));
    // The bookmark is "where the core course stands"; practice lessons and
    // free practice never move it.
    let core = world
        .resource::<Lessons>()
        .0
        .iter()
        .any(|lesson| lesson.id == id && lesson.core);
    let mut profile = world.resource_mut::<Profile>();
    profile.0.version = 1;
    if core {
        profile.0.resume = Some(id);
    }
    profile.save();
    world
        .resource_mut::<NextState<AppState>>()
        .set(AppState::Playing);
    world
        .resource_mut::<NextState<crate::menu::MenuScreen>>()
        .set(crate::menu::MenuScreen::Hidden);
}
fn relaunch(world: &mut World) {
    if let Some(next) = world.remove_resource::<Relaunch>() {
        launch(world, next.0);
    }
}
fn restart(world: &mut World, id: String) {
    world.insert_resource(Relaunch(id));
    world
        .resource_mut::<NextState<AppState>>()
        .set(AppState::MainMenu);
}

/// Item markers sit on the surface itself (a worktop or the floor); each item
/// is lifted by its own half-height so nothing sinks into a bench or floats.
fn fixture(
    world: &mut World,
    kind: ContainerKind,
    surface: Vec3,
    contents: &[(&str, i32)],
    label: Option<&str>,
) -> Entity {
    let db = world.resource::<crate::chem_data::ChemDb>().0.clone();
    let mut state = SystemState::<Commands>::new(world);
    let id = crate::containers::spawn_container(
        &mut state.get_mut(world).expect("Commands are available"),
        kind,
        surface + Vec3::Y * kind.dimensions().1 * 0.5,
    );
    state.apply(world);
    let mut solution = Solution::new(kind.capacity());
    for (key, amount) in contents {
        let reagent = db.reagent(key);
        let r = db.reagents.get(reagent);
        let _ = solution.add_profiled(reagent, Units::whole(*amount), 1.0, r.ph);
    }
    world.get_mut::<Container>(id).unwrap().solution = solution;
    if let Some(text) = label {
        world
            .entity_mut(id)
            .insert(crate::labels::Label(text.into()));
    }
    id
}
fn actor(world: &mut World, name: &str, kind: Actor, at: Vec3) -> Entity {
    world
        .spawn((
            crate::crew::CrewMember {
                name: name.into(),
                role: if kind == Actor::Customer {
                    "Training"
                } else {
                    "Medical"
                }
                .into(),
            },
            kind,
            crate::interaction::Interactable::new(name),
            crate::crew::CrewRoute::to(at),
            Transform::from_translation(at),
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            crate::until_we_leave_the_lab(),
        ))
        .id()
}
fn spot(world: &World, id: &str) -> Vec3 {
    world
        .resource::<TrainingSpots>()
        .0
        .get(id)
        .expect("validated training marker")
        .translation
}
/// The final order: one bottle that takes 7.5u each of Oxygen, Carbon and
/// Sugar. The ChemMaster's presets cannot make 7.5u, so it needs a typed amount.
const INDEPENDENT_ORDER: Units = Units::from_raw(2250);

fn independent_order(solution: &Solution, db: &crate::chem_data::ChemDb) -> bool {
    solution.len() == 1 && solution.volume_of(db.reagent("inaprovaline")) == INDEPENDENT_ORDER
}

fn spawn_customer(world: &mut World, runner: &Runner, accepted: bool) {
    let at = spot(world, "customer");
    let id = actor(world, "Practice Customer", Actor::Customer, at);
    let independent = runner.lesson == "independent";
    let order = crate::orders::Order {
        reagent: world
            .resource::<crate::chem_data::ChemDb>()
            .reagent(if independent {
                "inaprovaline"
            } else {
                "kelotane"
            }),
        specific: true,
        minimum_purity: 0.0,
        amount: if independent {
            INDEPENDENT_ORDER
        } else {
            Units::whole(10)
        },
        plea: if independent {
            "Please prepare 22.5u of clean Inaprovaline in one bottle for Medical supplies. I will keep it for later use. This practice request is untimed.".into()
        } else {
            "Please prepare 10u of Kelotane in a bottle. This practice request is untimed.".into()
        },
        patience: 600.0,
        waited: 0.0,
        remedy: None,
    };
    let context = crate::order_intake::RequestContext {
        id: runner.epoch,
        source: crate::order_intake::RequestSource::Specific,
        campaign: None,
        greeting: crate::order_intake::GreetingKind::Ordinary,
        step: None,
    };
    if runner.lesson == "independent" {
        world.entity_mut(id).insert(crate::orders::RetainsDelivery {
            request: "training.medical_supplies".into(),
        });
    }
    if accepted {
        world.entity_mut(id).insert((
            order,
            context,
            crate::order_intake::AcceptedOrder {
                sequence: runner.epoch,
            },
        ));
    } else {
        world
            .entity_mut(id)
            .insert(crate::order_intake::PendingOrder::new(order, context));
    }
}
fn mistake(world: &mut World) -> Entity {
    let id = fixture(
        world,
        ContainerKind::Bottle,
        spot(world, "sample"),
        &[("kelotane", 10), ("silicon", 5)],
        Some("Kelotane - practice sample"),
    );
    world.entity_mut(id).insert(MistakeSample);
    id
}
fn prepare(world: &mut World) {
    if !world.contains_resource::<crate::lab::MapReady>()
        || !world.contains_resource::<crate::produce::ProduceCatalog>()
    {
        return;
    }
    let Some(mut runner) = world.remove_resource::<Runner>() else {
        return;
    };
    if runner.ready {
        world.insert_resource(runner);
        return;
    }
    if REQUIRED_SPOTS
        .iter()
        .any(|id| !world.resource::<TrainingSpots>().0.contains_key(*id))
    {
        world.insert_resource(runner);
        return;
    }
    let machines: Vec<_> = world
        .query::<(Entity, &Machine)>()
        .iter(world)
        .map(|(e, m)| (e, m.kind))
        .collect();
    if machines.len() < 7
        || (runner.lesson == "bench"
            && !machines
                .iter()
                .any(|(_, k)| *k == MachineKind::SynthesisBench))
    {
        world.insert_resource(runner);
        return;
    }
    // The chemist already starts at the station's `chemist_start`.
    if world
        .query_filtered::<Entity, With<LocalPlayer>>()
        .iter(world)
        .next()
        .is_none()
    {
        world.insert_resource(runner);
        return;
    }
    // Customers come in and leave by the sealed chemistry door: they appear
    // just inside it and walk back to it to go.
    let door = spot(world, "customer");
    world
        .resource_mut::<crate::crew::Departments>()
        .set("Training".into(), door);
    actor(
        world,
        "Lab Instructor",
        Actor::Instructor,
        spot(world, "instructor"),
    );
    let supplies = spot(world, "supplies");
    for i in 0..6 {
        fixture(
            world,
            if i == 5 {
                ContainerKind::LargeBeaker
            } else {
                ContainerKind::Beaker
            },
            supplies + Vec3::X * (i as f32 * 0.35),
            &[],
            None,
        );
    }
    let patient = actor(
        world,
        "Practice Patient",
        Actor::Patient,
        spot(world, "patient"),
    );
    world
        .get_mut::<crate::body::Body>(patient)
        .unwrap()
        .0
        .damage
        .burn = Units::whole(12);
    let cleanup_mesh = world
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(0.35, 0.7, 0.35));
    let cleanup_material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(Color::srgb(0.2, 0.65, 0.58));
    world.spawn((
        Actor::Cleanup,
        crate::interaction::Interactable {
            label: "Clear spills".into(),
        },
        Mesh3d(cleanup_mesh),
        MeshMaterial3d(cleanup_material),
        // The marker is on the floor; the 0.7 m box stands on it.
        Transform::from_translation(spot(world, "cleanup") + Vec3::Y * 0.35),
        Visibility::default(),
        crate::until_we_leave_the_lab(),
    ));
    match runner.lesson.as_str() {
        "bench" => {
            let bench = machines
                .iter()
                .find(|(_, k)| *k == MachineKind::SynthesisBench)
                .unwrap()
                .0;
            let at = world.get::<Transform>(bench).copied().unwrap_or_default();
            world
                .entity_mut(bench)
                .insert(crate::bench::BenchState::default());
            for (socket, parts, name) in [
                (
                    crate::bench::BenchSocket::FeedA,
                    vec![("sugar", 10)],
                    "Sugar feed",
                ),
                (
                    crate::bench::BenchSocket::Reaction,
                    vec![("saltwater", 20), ("water", 10)],
                    "Saline base",
                ),
                (
                    crate::bench::BenchSocket::Collection,
                    vec![],
                    "Collection beaker",
                ),
            ] {
                let id = fixture(
                    world,
                    ContainerKind::LargeBeaker,
                    at.translation + at.rotation * socket.offset(),
                    &parts,
                    Some(name),
                );
                world
                    .entity_mut(id)
                    .insert(crate::bench::InBench { bench, socket });
            }
        }
        "request" => spawn_customer(world, &runner, false),
        "batch" => spawn_customer(world, &runner, true),
        "delivery" => {
            spawn_customer(world, &runner, true);
            fixture(
                world,
                ContainerKind::Beaker,
                spot(world, "sample"),
                &[("kelotane", 10)],
                None,
            );
        }
        "mistake" => {
            mistake(world);
        }
        "independent" => spawn_customer(world, &runner, false),
        "reports" => {
            mistake(world);
        }
        "thermal" => {
            let sample = fixture(
                world,
                ContainerKind::Beaker,
                spot(world, "sample"),
                &[("nitrogen", 20)],
                Some("Nitrogen practice sample"),
            );
            world.entity_mut(sample).insert(PracticeSample::Thermal);
        }
        "ph" => {
            let sample = fixture(
                world,
                ContainerKind::Beaker,
                spot(world, "sample"),
                &[("water", 20)],
                Some("Water practice sample"),
            );
            world.entity_mut(sample).insert(PracticeSample::Ph);
        }
        "extraction" | "free" => {
            let aloe = world
                .resource::<crate::produce::ProduceCatalog>()
                .iter()
                .find(|k| k.name == "Aloe")
                .unwrap()
                .id;
            let mut state = SystemState::<Commands>::new(world);
            let at = spot(world, "sample") + Vec3::Y * crate::containers::set_down_lift(None);
            {
                let mut commands = state.get_mut(world).expect("Commands are available");
                for i in 0..2 {
                    crate::produce::spawn_produce(
                        &mut commands,
                        aloe,
                        at - Vec3::X * (i as f32 * 0.4),
                    );
                }
            }
            state.apply(world);
        }
        "application" => {
            fixture(
                world,
                ContainerKind::Beaker,
                spot(world, "sample"),
                &[("kelotane", 20)],
                None,
            );
        }
        "spills" => {
            let at = spot(world, "experiment");
            fixture(
                world,
                ContainerKind::Beaker,
                at,
                &[("potassium", 1)],
                Some("Potassium - 1u"),
            );
            fixture(
                world,
                ContainerKind::Beaker,
                at + Vec3::X * 0.45,
                &[("water", 1)],
                Some("Water - 1u"),
            );
            fixture(
                world,
                ContainerKind::Beaker,
                at + Vec3::X * 0.9,
                &[("water", 10)],
                Some("Water - spill practice"),
            );
        }
        _ => {}
    }
    runner.evidence.initial = world
        .query::<(Entity, &Container)>()
        .iter(world)
        .map(|(e, _)| e)
        .collect();
    runner.ready = true;
    runner.revision += 1;
    world.insert_resource(runner);
}

fn talk(
    mut requests: MessageReader<FromClient<crate::interaction::InteractRequested>>,
    mut commands: Commands,
    actors: Query<(Entity, &Actor, &Transform)>,
    players: Query<(&Transform, &crate::player::Chemist)>,
    mut runner: ResMut<Runner>,
    lessons: Res<Lessons>,
    puddles: Query<
        Entity,
        Or<(
            With<crate::chem_world::ChemicalPuddle>,
            With<crate::utility_ai::janitor::FloorResidue>,
        )>,
    >,
    settings: Res<crate::settings::Settings>,
    bindings: Option<Res<crate::local_input::presentation::InstructionBindings>>,
) {
    for request in requests.read() {
        let Ok((id, actor, at)) = actors.get(request.target) else {
            continue;
        };
        if !players.iter().any(|(p, c)| {
            c.client == request.client_id
                && crate::interaction::authority_target_in_reach(
                    p.translation,
                    at.translation,
                    crate::interaction::REACH,
                )
        }) {
            continue;
        }
        match actor {
            Actor::Instructor => {
                runner.evidence.set(Goal::Meet);
                let text=lessons.0.iter().find(|l|l.id==runner.lesson).and_then(|l|l.stages.get(runner.stage)).map(|s|s.explanation.clone()).unwrap_or_else(||"Choose a small question, predict, then measure. Pause offers more lessons and fresh supplies.".into());
                let text = crate::textbook::expand_for_input(&text, &settings, bindings.as_deref());
                crate::speech::say(&mut commands, id, text, crate::speech::SpeechTone::Neutral);
            }
            Actor::Cleanup => {
                for entity in &puddles {
                    commands.entity(entity).try_despawn();
                }
                if runner.evidence.has(Goal::Residue) {
                    runner.evidence.clean_requested = true;
                }
            }
            _ => {}
        }
    }
}

fn clean_amount(solution: &Solution, db: &crate::chem_data::ChemDb, amount: i32) -> bool {
    solution.len() == 1 && solution.volume_of(db.reagent("kelotane")) == Units::whole(amount)
}
fn in_experiment(world: &World, at: Vec3) -> bool {
    let Some(origin) = world
        .get_resource::<TrainingSpots>()
        .and_then(|s| s.0.get("experiment"))
    else {
        return false;
    };
    if let Some(areas) = world.get_resource::<crate::lab::WalkableAreas>() {
        if let Some(room) = areas.room_at(origin.translation) {
            return areas.room_at(at) == Some(room);
        }
    }
    crate::nav::flat_distance(origin.translation, at) < 6.0
}

fn observe(world: &mut World) {
    let Some(mut runner) = world.remove_resource::<Runner>() else {
        return;
    };
    if !runner.ready || runner.finished {
        world.insert_resource(runner);
        return;
    }
    let db = world.resource::<crate::chem_data::ChemDb>().0.clone();
    let db = crate::chem_data::ChemDb(db);
    let local = world
        .query_filtered::<(Entity, &InteractionMode), With<LocalPlayer>>()
        .iter(world)
        .next()
        .map(|(e, m)| (e, *m));
    let Some((player, mode)) = local else {
        world.insert_resource(runner);
        return;
    };
    // "Switch hands": both hands carry something and the player has scrolled
    // to the left one. Pickup fills the active (right) hand first, so the left
    // being active proves the switch rather than an accident of pickup order.
    use crate::containers::{ActiveHand, Hand, InventorySlot};
    let hands: Vec<_> = world
        .query::<(&InventorySlot, Option<&Container>)>()
        .iter(world)
        .filter(|(entry, _)| entry.owner == player && entry.slot.is_hand())
        .map(|(_, c)| c.map(|c| c.kind))
        .collect();
    let switched = world
        .get::<ActiveHand>(player)
        .is_some_and(|active| active.0 == Hand::Left);
    let evidence = &mut runner.evidence;
    if hands.len() == Hand::ALL.len() && switched {
        evidence.set(Goal::Select);
    }
    // The ChemMaster walkthrough opens with a swap, so it needs a spare beaker
    // still in hand after the first one is loaded.
    if hands.len() == Hand::ALL.len()
        && hands
            .iter()
            .all(|k| matches!(k, Some(ContainerKind::Beaker | ContainerKind::LargeBeaker)))
    {
        evidence.set(Goal::TwoBeakers);
    }
    match mode {
        InteractionMode::UsingMachine(e)
            if world
                .get::<Machine>(e)
                .is_some_and(|m| m.kind == MachineKind::SynthesisBench) =>
        {
            evidence.set(Goal::BenchOpened);
        }
        InteractionMode::ReadingBook(_)
            if crate::ui::visible_recipe(world)
                .is_some_and(|id| db.reactions.get(id).key == "kelotane") =>
        {
            evidence.set(Goal::Book)
        }
        InteractionMode::OrderConversation(customer, ..)
            if world.get::<Actor>(customer) == Some(&Actor::Customer) =>
        {
            evidence.set(Goal::Converse)
        }
        InteractionMode::Social { .. }
            if evidence.has(Goal::Accept)
                && crate::ui::visible_order_department(world)
                    == Some(crate::orders::Department::Medical) =>
        {
            evidence.set(Goal::Directory)
        }
        InteractionMode::Inspecting { item, .. } if evidence.packages.contains(&item) => {
            evidence.set(Goal::Inspect)
        }
        _ => {}
    }
    if mode == InteractionMode::AiConsole
        && crate::rogue_ai::visible_terminal(world).is_some_and(|entity| {
            world
                .get::<crate::rogue_ai::AiDevice>(entity)
                .is_some_and(|device| device.spot == crate::rogue_ai::LAB_TERMINAL)
        })
    {
        evidence.set(Goal::Terminal);
    }
    if world.query_filtered::<&crate::order_intake::RequestContext, With<crate::order_intake::AcceptedOrder>>()
        .iter(world).any(|c| c.id == runner.epoch) { evidence.set(Goal::Accept); }
    let containers: Vec<_> = world
        .query::<(Entity, &Container, Option<&HeldBy>, Option<&InSlot>)>()
        .iter(world)
        .map(|(e, c, h, s)| {
            (
                e,
                Container {
                    kind: c.kind,
                    solution: c.solution.clone(),
                },
                h.map(|h| h.0),
                s.map(|s| s.0),
            )
        })
        .collect();
    let machines: HashMap<_, _> = world
        .query::<(Entity, &Machine)>()
        .iter(world)
        .map(|(e, m)| (e, m.kind))
        .collect();
    let machine_kind = |entity| machines.get(&entity).copied();
    let mut feedback = None;
    for (id, c, held, slot) in &containers {
        let sol = &c.solution;
        if let Some(socket) = world.get::<crate::bench::InBench>(*id) {
            let saline = db.reagent("saline_glucose");
            if sol.volume_of(saline) >= Units::whole(10) && sol.purity_of(saline) >= 0.7 {
                if socket.socket == crate::bench::BenchSocket::Reaction {
                    evidence.set(Goal::ControlledBenchBatch);
                }
                if socket.socket == crate::bench::BenchSocket::Collection {
                    evidence.set(Goal::BenchCollection);
                }
            }
        }
        if *held == Some(player)
            && matches!(c.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
        {
            evidence.held.insert(*id);
            evidence.set(Goal::Pickup);
        }
        if clean_amount(sol, &db, 10) {
            evidence.set(Goal::Batch10);
        }
        if independent_order(sol, &db)
            && matches!(c.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
        {
            evidence.set(Goal::InaprovalineBatch);
        }
        // Purifying the supplied bottle keeps 90% of its Kelotane, so that
        // recovery is clean but no longer a round 10u or 20u.
        let purified = world.get::<MistakeSample>(*id).is_some()
            && sol.len() == 1
            && sol.volume_of(db.reagent("kelotane")).is_positive();
        if evidence.has(Goal::AnalyzeMistake)
            && (clean_amount(sol, &db, 10) || clean_amount(sol, &db, 20) || purified)
        {
            evidence.set(Goal::Repair);
        }
        if world.get::<PracticeSample>(*id) == Some(&PracticeSample::Thermal) {
            if slot.is_some_and(|s| machine_kind(s) == Some(MachineKind::ReactionChamber))
                && sol.temperature.0 >= 325.0
            {
                evidence.warm.insert(*id);
                evidence.set(Goal::Warm);
            }
            if evidence.warm.contains(id) {
                if slot.is_none() {
                    evidence.set(Goal::RemovedWarm);
                }
                if evidence.has(Goal::RemovedWarm)
                    && slot.is_some_and(|s| machine_kind(s) == Some(MachineKind::ReactionChamber))
                    && sol.temperature.0 < 300.0
                {
                    evidence.set(Goal::Cool);
                }
            }
        }
        if world.get::<PracticeSample>(*id) == Some(&PracticeSample::Ph) {
            if (sol.ph() - 8.0).abs() <= 0.2 {
                evidence.ph_sample = Some(*id);
                evidence.set(Goal::PhShift);
            } else if !evidence.has(Goal::PhShift) && (sol.ph() - 7.0).abs() > 0.3 {
                feedback = Some("Aim for pH 8 (7.8–8.2). Check the same Water sample after each 1u addition; use Acidic Buffer to correct an overshoot.");
            }
            if evidence.ph_sample == Some(*id)
                && evidence.has(Goal::PhShift)
                && (sol.ph() - 7.0).abs() < 0.3
            {
                evidence.set(Goal::PhReturn);
            }
        }
    }
    // Both sizes must exist together. Growing one 10u sample to 20u does not demonstrate two batches.
    if runner.lesson == "measurement" {
        let small = containers
            .iter()
            .find(|(_, c, ..)| clean_amount(&c.solution, &db, 10));
        let large = containers
            .iter()
            .find(|(_, c, ..)| clean_amount(&c.solution, &db, 20));
        if let (Some((a, ..)), Some((b, ..))) = (small, large) {
            if a != b {
                evidence.measured.extend([*a, *b]);
                evidence.set(Goal::Measured);
            }
        }
    }
    let buffers: Vec<_> = world
        .query::<(Entity, &crate::machines::Buffer)>()
        .iter(world)
        .map(|(e, b)| (e, b.0.clone()))
        .collect();
    if evidence.has(Goal::AnalyzeMistake)
        && buffers
            .iter()
            .any(|(_, s)| clean_amount(s, &db, 10) || clean_amount(s, &db, 20))
    {
        evidence.set(Goal::Repair);
    }
    use crate::interaction::observations::ActionCommitted;
    let actions: Vec<_> = world
        .get_resource_mut::<Messages<ActionCommitted>>()
        .map(|mut m| m.drain().collect())
        .unwrap_or_default();
    for action in actions {
        match action {
            ActionCommitted::Packaged {
                actor,
                machine,
                package,
                kind,
                solution,
            } if actor == player && machine_kind(machine) == Some(MachineKind::MixingChamber) => {
                let clean = match runner.lesson.as_str() {
                    "application" => clean_amount(&solution, &db, 5),
                    "independent" => independent_order(&solution, &db),
                    _ => clean_amount(&solution, &db, 10),
                };
                if clean && (runner.lesson == "application" || kind == ContainerKind::Bottle) {
                    evidence.packages.insert(package);
                    evidence.forms.insert(kind);
                    evidence.set(Goal::Package);
                } else {
                    feedback = Some(if runner.lesson == "application" {
                        "Package exactly 5u of clean Kelotane per form. Make two different forms, including a syringe."
                    } else if runner.lesson == "independent" {
                        "Package exactly 22.5u of clean Inaprovaline in one bottle."
                    } else {
                        "Package exactly 10u of clean Kelotane in a bottle. Correct or separate the batch before packaging again."
                    });
                }
            }
            ActionCommitted::Transfer {
                actor,
                machine,
                sample,
                reagent,
                amount,
                to_buffer,
                ..
            } if actor == player
                && reagent == db.reagent("kelotane")
                && amount.is_positive()
                && machine_kind(machine) == Some(MachineKind::MixingChamber) =>
            {
                if evidence.measured.contains(&sample) {
                    evidence.transferred.insert(sample);
                    if to_buffer
                        && world
                            .get::<Container>(sample)
                            .is_some_and(|c| c.solution.volume_of(reagent).is_positive())
                    {
                        evidence.set(Goal::Divided);
                    }
                }
                if to_buffer
                    && evidence.ground.contains(&sample)
                    && buffers.iter().any(|(e, s)| {
                        *e == machine && s.len() == 1 && s.volume_of(reagent).is_positive()
                    })
                {
                    evidence.extracted.insert(sample);
                    evidence.set(Goal::Extracted);
                }
            }
            ActionCommitted::Ground {
                actor,
                machine,
                sample,
                produce,
            } if actor == player
                && machine_kind(machine) == Some(MachineKind::Grinder)
                && world
                    .get_resource::<crate::produce::ProduceCatalog>()
                    .is_some_and(|c| c.get(produce).name == "Aloe") =>
            {
                evidence.ground.insert(sample);
                // A new grind is a new batch even when the player reuses the beaker.
                evidence.extracted.remove(&sample);
                evidence.set(Goal::Ground);
            }
            ActionCommitted::Purified {
                sample,
                machine,
                reagent,
            } if evidence.ground.contains(&sample)
                && !evidence.extracted.contains(&sample)
                && evidence.has(Goal::Extracted)
                && machine_kind(machine) == Some(MachineKind::Analyzer)
                && reagent == db.reagent("kelotane")
                && world
                    .get::<crate::machines::HplcReport>(machine)
                    .is_some_and(|r| {
                        r.product == reagent
                            && r.product_amount.is_positive()
                            && r.product_amount < r.input_amount
                    }) =>
            {
                evidence.set(Goal::Purified)
            }
            ActionCommitted::Applied {
                actor,
                item,
                target,
                solution,
            } if actor == player
                && evidence.packages.contains(&item)
                && world
                    .get::<Container>(item)
                    .is_some_and(|c| c.kind == ContainerKind::Syringe)
                && world.get::<Actor>(target) == Some(&Actor::Patient)
                && clean_amount(&solution, &db, 5) =>
            {
                evidence.treated = Some(target);
                evidence.set(Goal::Treated);
            }
            _ => {}
        }
    }
    if evidence.forms.len() >= 2 && evidence.forms.contains(&ContainerKind::Syringe) {
        evidence.set(Goal::TwoForms);
    }
    if evidence.has(Goal::Divided)
        && evidence.measured.len() == 2
        && evidence.measured.is_subset(&evidence.transferred)
        && (buffers.iter().any(|(_, s)| clean_amount(s, &db, 30))
            || containers
                .iter()
                .any(|(_, c, ..)| clean_amount(&c.solution, &db, 30)))
    {
        evidence.set(Goal::Recombined);
    }
    for snapshot in world
        .query::<&crate::analysis_reports::AnalyzerSnapshot>()
        .iter(world)
    {
        if evidence.scans.contains_key(&snapshot.report.id) {
            continue;
        }
        let current = world
            .get::<Container>(snapshot.item)
            .filter(|c| snapshot.report.matches(&c.solution, &db));
        if current.is_some()
            && world.get::<MistakeSample>(snapshot.item).is_some()
            && snapshot.report.chemicals.iter().any(|c| c.key == "silicon")
        {
            evidence.report_sample = Some(snapshot.item);
            evidence.set(Goal::AnalyzeMistake);
        }
        if evidence.has(Goal::StaleReport)
            && evidence.report_sample == Some(snapshot.item)
            && current.is_some()
        {
            evidence.set(Goal::Reanalyzed);
        }
        evidence.scans.insert(snapshot.report.id, snapshot.clone());
    }
    for (report, inventory) in world
        .query::<(
            &crate::analysis_reports::AnalysisReport,
            Option<&InventorySlot>,
        )>()
        .iter(world)
    {
        if inventory.is_some_and(|s| s.owner == player)
            && evidence
                .scans
                .get(&report.id)
                .is_some_and(|s| Some(s.item) == evidence.report_sample)
        {
            evidence.printed.insert(report.id);
            evidence.set(Goal::Printed);
        }
    }
    if evidence.printed.iter().any(|id| {
        evidence.scans.get(id).is_some_and(|s| {
            Some(s.item) == evidence.report_sample
                && world
                    .get::<Container>(s.item)
                    .is_some_and(|c| !s.report.matches(&c.solution, &db))
        })
    }) {
        evidence.set(Goal::StaleReport);
    }
    if evidence.treated.is_some_and(|patient| {
        world
            .get::<crate::body::Body>(patient)
            .is_some_and(|body| body.0.damage.burn < Units::whole(12))
    }) {
        evidence.set(Goal::Recovered);
    }
    if runner.lesson == "spills" {
        let mut spills = 0;
        for (at, puddle) in world
            .query::<(&Transform, &crate::chem_world::ChemicalPuddle)>()
            .iter(world)
        {
            if !in_experiment(world, at.translation) {
                continue;
            }
            spills += 1;
            if puddle.owner == Some(player) {
                if puddle.solution.len() == 1
                    && puddle.solution.volume_of(db.reagent("water")).is_positive()
                {
                    evidence.set(Goal::Puddle);
                }
                if evidence.has(Goal::Puddle)
                    && puddle.solution.volume_of(db.reagent("ash")).is_positive()
                {
                    evidence.set(Goal::Residue);
                }
            }
        }
        spills += world
            .query_filtered::<&Transform, With<crate::utility_ai::janitor::FloorResidue>>()
            .iter(world)
            .filter(|t| in_experiment(world, t.translation))
            .count();
        if evidence.clean_requested && evidence.has(Goal::Residue) && spills == 0 {
            evidence.set(Goal::Clean);
        }
    }
    if let Some(feedback) = feedback {
        if runner.feedback != feedback {
            runner.feedback = feedback.into();
            runner.revision += 1;
        }
    }
    // Consume only committed delivery records for this exercise generation.
    let deliveries: Vec<_> = world
        .resource_mut::<Messages<DeliveryEvidence>>()
        .drain()
        .collect();
    let mut retry_delivery = false;
    for event in deliveries {
        if event.request != runner.epoch || !evidence.handovers.insert(event.container) {
            continue;
        }
        let wanted = 10;
        let reason = if runner.lesson == "independent" {
            if event.kind != ContainerKind::Bottle {
                Some("The order wants one bottle. Package all 22.5u of Inaprovaline into a single bottle at the mixer.")
            } else if !independent_order(&event.actual, &db) || !event.outcome.is_good() {
                Some("The order needs exactly 22.5u of clean Inaprovaline. Correct the batch and try again.")
            } else {
                None
            }
        } else if event.kind != ContainerKind::Bottle {
            Some("The request needs a bottle. Package a fresh 10u Kelotane bottle and try again.")
        } else if !clean_amount(&event.actual, &db, wanted) || !event.outcome.is_good() {
            Some("That bottle did not meet the request. Use exactly 10u of clean Kelotane; correct, separate, or remake the mixture and try again.")
        } else if !evidence.packages.contains(&event.container) {
            Some("Package this exercise's 10u bottle at the mixer, then try again.")
        } else if runner.lesson == "delivery" && !evidence.has(Goal::Inspect) {
            Some(
                "Inspect your next bottle before delivering it. Check its contents and 10u amount.",
            )
        } else {
            None
        };
        if reason.is_none() {
            evidence.deliveries += 1;
            runner.feedback.clear();
            runner.revision += 1;
            evidence.set(Goal::Deliver);
        } else {
            #[cfg(debug_assertions)]
            if std::env::args().any(|a| a == "--tutorial-playtest") {
                let _ = std::fs::write("target/tutorial-playtest/delivery-retry.txt", format!("outcome={:?}, kind={:?}, amount={}, clean={}, packaged={}, inspection_taught={}, actual={:?}", event.outcome, event.kind, event.actual.total_volume(), clean_amount(&event.actual, &db, wanted), evidence.packages.contains(&event.container), evidence.has(Goal::Inspect), event.actual));
            }
            runner.feedback = reason.unwrap().into();
            runner.revision += 1;
            retry_delivery = true;
        }
    }
    let reading = world.resource::<crate::settings::Paused>().0
        || matches!(
            mode,
            InteractionMode::ReadingBook(_)
                | InteractionMode::Inspecting { .. }
                | InteractionMode::Social { .. }
                | InteractionMode::OrderConversation(..)
        );
    let heating = containers.iter().any(|(_, c, _, slot)| {
        slot.is_some_and(|machine| {
            world
                .get::<crate::machines::Thermostat>(machine)
                .is_some_and(|t| t.powered && (t.target.0 - c.solution.temperature.0).abs() > 1.0)
        })
    });
    let processing = heating
        || world
            .query::<&crate::machines::AgitationRun>()
            .iter(world)
            .next()
            .is_some()
        || containers
            .iter()
            .any(|(_, c, ..)| chem_sim::is_reacting(&c.solution, &db.reactions));
    if evidence.goals.len() != runner.last_goal_count {
        runner.last_goal_count = evidence.goals.len();
        runner.idle = 0.0;
    } else if !reading && !processing {
        runner.idle += world.resource::<Time>().delta_secs();
    }
    if runner.idle >= 45.0 && !runner.offered {
        runner.offered = true;
        runner.revision += 1;
    }
    if retry_delivery {
        spawn_customer(world, &runner, retry_delivery);
    }
    world.insert_resource(runner);
}

fn advance(world: &mut World) {
    let Some(mut runner) = world.remove_resource::<Runner>() else {
        return;
    };
    let active = !world.resource::<crate::settings::Paused>().0
        && world
            .query_filtered::<&InteractionMode, With<LocalPlayer>>()
            .iter(world)
            .all(|m| m.is_roaming());
    if !runner.ready || runner.finished || runner.lesson == "free" {
        if runner.recap_left > 0.0 && active {
            runner.recap_left =
                (runner.recap_left - world.resource::<Time>().delta_secs()).max(0.0);
        }
        world.insert_resource(runner);
        return;
    }
    if runner.recap_left > 0.0 && active {
        runner.recap_left = (runner.recap_left - world.resource::<Time>().delta_secs()).max(0.0);
    }
    let lesson = world
        .resource::<Lessons>()
        .0
        .iter()
        .find(|l| l.id == runner.lesson)
        .cloned()
        .unwrap();
    while lesson
        .stages
        .get(runner.stage)
        .is_some_and(|s| runner.evidence.has(s.goal))
    {
        runner.stage += 1;
        runner.hint = 0;
        runner.idle = 0.0;
        runner.offered = false;
        runner.feedback.clear();
        runner.revision += 1;
    }
    if runner.stage == lesson.stages.len() {
        runner.recap = lesson.recap.clone();
        runner.recap_left = 3.0;
        let next = if lesson.core {
            world
                .resource::<Lessons>()
                .0
                .iter()
                .filter(|l| l.core)
                .skip_while(|l| l.id != lesson.id)
                .nth(1)
                .map(|l| l.id.clone())
        } else {
            None
        };
        {
            let mut profile = world.resource_mut::<Profile>();
            profile.0.completed.insert(lesson.id.clone());
            profile.0.skipped.remove(&lesson.id);
            if lesson.core {
                profile.0.resume = next.clone();
            }
            profile.save();
        }
        if let Some(next) = next {
            runner.lesson = next.clone();
            runner.stage = 0;
            runner.evidence = default();
            runner.evidence.initial = world
                .query::<(Entity, &Container)>()
                .iter(world)
                .map(|(e, _)| e)
                .collect();
            runner.epoch = rand::random::<u64>() | TRAINING_REQUEST_BIT;
            // Keep the accepted first request's identity through preparation and delivery.
            for mut context in world
                .query::<&mut crate::order_intake::RequestContext>()
                .iter_mut(world)
            {
                context.id = runner.epoch;
            }
            match next.as_str() {
                "request" => spawn_customer(world, &runner, false),
                "mistake" => {
                    mistake(world);
                }
                "independent" => spawn_customer(world, &runner, false),
                _ => {}
            }
            runner.evidence.initial = world
                .query::<(Entity, &Container)>()
                .iter(world)
                .map(|(e, _)| e)
                .collect();
            runner.evidence.scans = world
                .query::<&crate::analysis_reports::AnalyzerSnapshot>()
                .iter(world)
                .map(|s| (s.report.id, s.clone()))
                .collect();
        } else {
            runner.finished = true;
        }
        runner.revision += 1;
    }
    if let Some(stage) = world
        .resource::<Lessons>()
        .0
        .iter()
        .find(|l| l.id == runner.lesson)
        .and_then(|l| l.stages.get(runner.stage))
        .cloned()
    {
        let explanation = world
            .get_resource::<crate::settings::Settings>()
            .map_or_else(
                || stage.explanation.clone(),
                |settings| {
                    crate::textbook::expand_for_input(
                        &stage.explanation,
                        settings,
                        world
                            .get_resource::<crate::local_input::presentation::InstructionBindings>(
                            ),
                    )
                },
            );
        if runner.last_explanation != explanation && runner.lesson != "independent" {
            runner.last_explanation = explanation.clone();
            let instructor = world
                .query::<(Entity, &Actor)>()
                .iter(world)
                .find(|(_, a)| **a == Actor::Instructor)
                .map(|(e, _)| e);
            if let Some(id) = instructor {
                let mut state = SystemState::<Commands>::new(world);
                crate::speech::say(
                    &mut state.get_mut(world).expect("Commands are available"),
                    id,
                    explanation,
                    crate::speech::SpeechTone::Neutral,
                );
                state.apply(world);
            }
        }
    }
    world.insert_resource(runner);
}
