//! The JOYEUSE console: what a terminal or the core says, and what a
//! chemist can do there.
//!
//! The same panel serves every phase. Online it is useful: status, recipe
//! advisories, the open upkeep request. Drifting, it answers the same menu
//! with bad advice, which is the tell. Rogue, it refuses, trades, and turns
//! on whoever opened a seized terminal. At the core it runs the purge.

use bevy::ecs::entity::MapEntities;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use super::*;
use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::crew::CrewMember;
use crate::interaction::InteractRequested;
use crate::lab::Solid;
use crate::machines::chemist_entity;
use crate::orders::Department;
use crate::player::Chemist;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiConsoleChoice {
    Status,
    /// The lab terminal's recipe advisory.
    Advisory,
    /// A department terminal's own readout, in place of the advisory.
    Department,
    Trace,
    Bargain,
    Isolate,
    BeginPurge,
    HoldPurge,
    Wipe,
    Restore,
    Role,
    Request,
    History,
    Transfer,
}

/// A chemist pressed a console button.
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct AiConsoleAction {
    #[entities]
    pub target: Entity,
    pub choice: AiConsoleChoice,
    pub session: u64,
}

/// The console as one chemist sees it now. Sent only to them.
#[derive(Message, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub struct AiConsoleOpened {
    #[entities]
    pub target: Entity,
    pub title: String,
    pub text: String,
    pub actions: Vec<(AiConsoleChoice, String)>,
    pub session: u64,
}

/// Refreshes an existing session; never requests that a client open a panel.
#[derive(Message, Clone, Debug, Serialize, Deserialize)]
pub struct AiConsoleUpdated(pub AiConsoleOpened);

impl MapEntities for AiConsoleUpdated {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        self.0.map_entities(mapper);
    }
}

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct AiConsoleClosed {
    #[entities]
    pub target: Entity,
    pub session: u64,
}

#[derive(Clone)]
pub(super) struct Session {
    pub client: ClientId,
    pub player: Entity,
    pub target: Entity,
    pub id: u64,
    refresh_in: f32,
    last_text: String,
    answer: Option<String>,
    state: Option<ScreenState>,
}

#[derive(Clone, Copy, PartialEq)]
struct ScreenState {
    phase: AiPhase,
    isolated: bool,
    access: Access,
    stage: u8,
    counter: Countermeasure,
    holder: Option<Entity>,
}

/// Ephemeral: loading a career never restores an operator or open panel.
#[derive(Resource, Default)]
pub(super) struct Sessions {
    next: u64,
    pub active: Vec<Session>,
}

impl Sessions {
    pub(super) fn begin(&mut self, client: ClientId, player: Entity, target: Entity) -> u64 {
        self.active.retain(|s| s.client != client);
        self.next = self.next.saturating_add(1);
        self.active.push(Session {
            client,
            player,
            target,
            id: self.next,
            refresh_in: 0.0,
            last_text: String::new(),
            answer: None,
            state: None,
        });
        self.next
    }
}

fn screen_state(progress: &AiProgress) -> ScreenState {
    ScreenState {
        phase: progress.phase,
        isolated: progress.isolated,
        access: progress.access,
        stage: progress.purge.stage,
        counter: progress.purge.counter,
        holder: progress.purge.holder,
    }
}

pub(super) fn close(
    mut requests: MessageReader<FromClient<AiConsoleClosed>>,
    mut sessions: ResMut<Sessions>,
    mut progress: ResMut<AiProgress>,
) {
    for request in requests.read() {
        sessions.active.retain(|s| {
            let closing = s.client == request.client_id
                && s.target == request.target
                && s.id == request.session;
            if closing && progress.purge.holder == Some(s.player) {
                progress.purge.holder = None;
            }
            !closing
        });
    }
}

pub(super) fn reset_sessions(mut sessions: ResMut<Sessions>) {
    // Keep the monotonic counter so late packets cannot match a later session.
    sessions.active.clear();
}

/// Validates every session, then refreshes purge displays after authority state
/// has advanced. Character selection is never run by display refreshes.
#[allow(clippy::too_many_arguments)]
pub(super) fn refresh(
    time: Res<Time>,
    world: ConsoleWorld,
    actors: Actors,
    mut sessions: ResMut<Sessions>,
    mut progress: ResMut<AiProgress>,
    station: Res<AiStation>,
    devices: Query<(&AiDevice, &Transform)>,
    mut replies: MessageWriter<ToClients<AiConsoleUpdated>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.25);
    sessions.active.retain_mut(|session| {
        let valid = devices.get(session.target).ok().filter(|(_, at)| {
            actors.reach(session.client, session.target, at.translation) == Some(session.player)
        });
        let Some((device, _)) = valid else {
            if progress.purge.holder == Some(session.player) {
                progress.purge.holder = None;
            }
            return false;
        };
        let state = screen_state(&progress);
        let changed = session.state != Some(state);
        if changed {
            // A previous answer belongs to its previous operating state. In
            // particular a wiped instance must not display its old ambitions.
            session.answer = None;
        }
        if !changed
            && !matches!(
                mode(&world, &progress),
                Mode::Rogue | Mode::Purge | Mode::Lockdown
            )
        {
            return true;
        }
        session.refresh_in -= dt;
        if !changed && session.refresh_in > 0.0 {
            return true;
        }
        let mut screen = view(
            &world,
            &progress,
            &station,
            session.target,
            device,
            session.answer.clone(),
        );
        screen.session = session.id;
        // Stage/counter changes bypass the periodic cadence.
        if changed || session.refresh_in <= 0.0 {
            session.refresh_in = 1.0;
            session.state = Some(state);
            if session.last_text != screen.text {
                session.last_text = screen.text.clone();
                replies.write(ToClients {
                    targets: SendTargets::Single(session.client),
                    message: AiConsoleUpdated(screen),
                });
            }
        }
        true
    });
}

/// Whether `request_client` can work the fixture `device` at `target`: in
/// reach, standing, with nothing solid between. The fixture's own box (the
/// core has one) does not count against reaching it.
pub(super) fn valid_action(
    request_client: ClientId,
    device: Entity,
    target: Vec3,
    chemists: &Query<(Entity, &Chemist)>,
    actors: &Query<(&Transform, &Body)>,
    solids: &Query<(Entity, &Transform, &Solid)>,
    reach: f32,
) -> Option<Entity> {
    let player = chemist_entity(chemists, request_client)?;
    let (actor, body) = actors.get(player).ok()?;
    if body.0.collapsed
        || !crate::interaction::authority_target_in_reach(actor.translation, target, reach)
        || solids.iter().any(|(entity, at, solid)| {
            entity != device
                && crate::interaction::authority_segment_blocked(
                    actor.translation,
                    target,
                    at.translation,
                    solid.half_extents,
                )
        })
    {
        return None;
    }
    Some(player)
}

/// Everything a console reads. Bundled to stay under the system parameter cap.
#[derive(SystemParam)]
pub(super) struct ConsoleWorld<'w, 's> {
    pub script: Res<'w, Script>,
    pub campaign: Option<Res<'w, Campaign>>,
    pub session: Option<Res<'w, crate::session::SessionKind>>,
    pub db: Option<Res<'w, ChemDb>>,
    pub knowledge: Option<ResMut<'w, crate::knowledge::Knowledge>>,
    pub supplies: Option<Res<'w, crate::utility_ai::DepartmentSupplies>>,
    pub areas: Option<Res<'w, crate::lab::WalkableAreas>>,
    pub spots: Res<'w, CrisisSpots>,
    pub crew: Query<
        'w,
        's,
        (
            &'static Transform,
            &'static Body,
            Option<&'static Bloodstream>,
        ),
        With<CrewMember>,
    >,
    pub departments: super::readouts::DepartmentData<'w, 's>,
}

/// What the console is doing, from the arc's point of view.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Online,
    /// Bad advice: each answer is wrong with this chance.
    Drift(f32),
    Rogue,
    Purge,
    Lockdown,
}

fn training(world: &ConsoleWorld) -> bool {
    world.session.as_deref() == Some(&crate::session::SessionKind::Training)
}

fn mode(world: &ConsoleWorld, progress: &AiProgress) -> Mode {
    if training(world) {
        return Mode::Online;
    }
    if !world
        .campaign
        .as_deref()
        .is_some_and(|campaign| running(campaign, progress))
        || progress.isolated
    {
        return Mode::Online;
    }
    match progress.phase {
        AiPhase::Drift => {
            let total = world.script.drift_seconds.1.max(1.0);
            // Rarely wrong at first, mostly wrong by the end.
            Mode::Drift((0.35 + 0.5 * (1.0 - progress.drift_left / total)).clamp(0.35, 0.85))
        }
        AiPhase::Rogue => Mode::Rogue,
        AiPhase::Purge => Mode::Purge,
        AiPhase::Lockdown => Mode::Lockdown,
    }
}

/// "Medical terminal", "command core".
fn where_label(spot: &str, role: DeviceRole) -> String {
    if role == DeviceRole::Core {
        return "COMMAND CORE".into();
    }
    if spot == LAB_TERMINAL {
        return "CHEMISTRY TERMINAL".into();
    }
    match network::department_of(spot) {
        Some(department) => format!("{} TERMINAL", format!("{department:?}").to_uppercase()),
        None => "STATION TERMINAL".into(),
    }
}

/// The department a terminal reports on. `None` for the lab terminal and the
/// core.
fn terminal_department(device: &AiDevice) -> Option<Department> {
    (device.role == DeviceRole::Terminal && device.spot != LAB_TERMINAL)
        .then(|| network::department_of(&device.spot))
        .flatten()
}

/// Where a fixture is, in a room name a player knows.
pub(super) fn fixture_room(spot: &str) -> String {
    if spot == LAB_TERMINAL || spot == "ai.camera.chemistry" {
        return "in Chemistry".into();
    }
    if spot == AIR_HUB || spot == "ai.camera.atmos" {
        return "in Atmos".into();
    }
    match network::department_of(spot) {
        Some(department) => format!("in {department:?}"),
        None => "on the Bridge".into(),
    }
}

/// The station status readout. While drifting, some of it is wrong.
pub(super) fn status(world: &ConsoleWorld, corrupt: f32, rng: &mut impl Rng) -> String {
    let lines = &world.script.lines;
    let mut out = vec![lines.status_header.clone()];
    let flip = (rng.random::<f32>() < corrupt).then(|| rng.random_range(0..Department::ALL.len()));
    for (index, department) in Department::ALL.iter().enumerate() {
        let reading = world
            .supplies
            .as_deref()
            .map(|supplies| supplies.reading(*department))
            .unwrap_or(crate::utility_ai::StockLevel::Stocked);
        let mut line = match reading {
            crate::utility_ai::StockLevel::Stocked => &lines.status_stocked,
            crate::utility_ai::StockLevel::Low => &lines.status_low,
            crate::utility_ai::StockLevel::Out => &lines.status_out,
        };
        if flip == Some(index) {
            // A starving department reads fine, a fine one reads starving.
            line = match reading {
                crate::utility_ai::StockLevel::Stocked => &lines.status_low,
                _ => &lines.status_stocked,
            };
        }
        out.push(fill(line, &[("department", &format!("{department:?}"))]));
    }
    let mut rooms: Vec<(String, u32)> = Vec::new();
    for (at, body, blood) in &world.crew {
        if !crate::crew::wants_medical_attention(body, blood) {
            continue;
        }
        let room = crate::crew::in_room(
            world
                .areas
                .as_deref()
                .and_then(|a| a.room_at(at.translation)),
        );
        match rooms.iter_mut().find(|(name, _)| *name == room) {
            Some((_, count)) => *count += 1,
            None => rooms.push((room, 1)),
        }
    }
    if rooms.is_empty() {
        out.push(lines.status_no_injured.clone());
    } else {
        let misplace = rng.random::<f32>() < corrupt;
        for (room, count) in rooms {
            // The casualty is real; the room it names is not.
            let room = if misplace {
                "in Botany".to_string()
            } else {
                room
            };
            out.push(fill(
                &lines.status_injured,
                &[("count", &count.to_string()), ("where", &room)],
            ));
        }
    }
    out.push(lines.status_loop.clone());
    out.join("\n")
}

/// A recipe advisory from a frontier recipe. Accurate ones also reveal a hint
/// in the book; corrupted ones never touch the book.
fn advisory(
    world: &mut ConsoleWorld,
    station: &mut AiStation,
    corrupt: f32,
    rng: &mut impl Rng,
) -> String {
    let lines = world.script.lines.clone();
    if training(world) {
        return world.db.as_deref().and_then(|db| {
            db.reactions.find("kelotane").map(|reaction| {
                format!("Practice advisory: {}\n\nIn a career, Recipe advisory offers a research hint for an undiscovered method. Review it in your recipe book; another advisory becomes available after its cooldown.", advisory_text(db, &lines, reaction.id, false, rng))
            })
        }).unwrap_or(lines.advisory_none);
    }
    if station.relearn_left > 0.0 {
        return lines.advisory_relearning;
    }
    if station.hint_in > 0.0 {
        return fill(
            &lines.advisory_cooling,
            &[(
                "minutes",
                &format!("{}", (station.hint_in / 60.0).ceil() as u32),
            )],
        );
    }
    let (Some(db), Some(knowledge)) = (world.db.as_deref(), world.knowledge.as_deref_mut()) else {
        return lines.advisory_none;
    };
    let frontier = knowledge.frontier(db);
    if frontier.is_empty() {
        return lines.advisory_none;
    }
    let reaction = frontier[station.advisory_cursor % frontier.len()];
    station.advisory_cursor = station.advisory_cursor.wrapping_add(1);
    station.hint_in = world.script.hint_cooldown_seconds;
    let wrong = rng.random::<f32>() < corrupt;
    if !wrong {
        knowledge.grant_hint(db, reaction);
    }
    advisory_text(db, &lines, reaction, wrong, rng)
}

pub(super) fn advisory_text(
    db: &ChemDb,
    lines: &Lines,
    reaction: chem_sim::ReactionId,
    wrong: bool,
    rng: &mut impl Rng,
) -> String {
    let recipe = db.reactions.get(reaction);
    let mut reactants: Vec<(String, f32)> = recipe
        .reactants
        .iter()
        .map(|(id, units)| (db.reagents.get(*id).name.clone(), units.as_f32()))
        .collect();
    let mut min_temp = recipe.min_temp.map(|k| k.0);
    let mut max_temp = recipe.max_temp.map(|k| k.0);
    if wrong {
        let temperature = min_temp.is_some() || max_temp.is_some();
        if temperature && rng.random_bool(0.6) {
            // Turn the window round: heat what wants cold, chill what wants heat.
            let (low, high) = (min_temp, max_temp);
            min_temp = high.map(|k| k + 40.0);
            max_temp = low.map(|k| (k - 40.0).max(180.0));
        } else if reactants.len() > 1 && rng.random_bool(0.5) {
            // The ratio of the first two, swapped.
            let (a, b) = (reactants[0].1, reactants[1].1);
            reactants[0].1 = b + 1.0;
            reactants[1].1 = a;
        } else {
            // Heat a recipe that never needed it.
            min_temp = Some(420.0);
            max_temp = None;
        }
    }
    let parts = |units: f32| {
        let n = units.round().max(1.0) as u32;
        if n == 1 {
            "1 part".to_string()
        } else {
            format!("{n} parts")
        }
    };
    let list: Vec<String> = reactants
        .iter()
        .map(|(name, units)| format!("{} {name}", parts(*units)))
        .collect();
    let mut conditions = String::new();
    match (min_temp, max_temp) {
        (Some(low), Some(high)) => {
            conditions.push_str(&format!(" between {low:.0}K and {high:.0}K"))
        }
        (Some(low), None) => conditions.push_str(&format!(" above {low:.0}K")),
        (None, Some(high)) => conditions.push_str(&format!(" below {high:.0}K")),
        (None, None) => {}
    }
    if !recipe.catalysts.is_empty() {
        let catalysts: Vec<String> = recipe
            .catalysts
            .iter()
            .map(|(id, _)| db.reagents.get(*id).name.clone())
            .collect();
        conditions.push_str(&format!(", with {} present", catalysts.join(" and ")));
    }
    if !recipe.process.is_ambient() {
        conditions.push_str(", agitated");
    }
    fill(
        &lines.advisory,
        &[
            ("product", &crate::knowledge::product_name(db, reaction)),
            ("reactants", &list.join(", ")),
            ("conditions", &conditions),
        ],
    )
}

/// The live link, as the trace shows it.
fn trace(script: &AiScript, progress: &AiProgress) -> String {
    let lines = &script.lines;
    let mut out = vec![lines.trace_header.clone()];
    for fixture in &progress.fixtures {
        let Some(role) = DeviceRole::of_spot(&fixture.spot) else {
            continue;
        };
        let line = if fixture.live() {
            &lines.trace_live
        } else {
            &lines.trace_offline
        };
        out.push(fill(
            line,
            &[
                ("name", &capitalize(role.name())),
                ("where", &fixture_room(&fixture.spot)),
            ],
        ));
    }
    if out.len() == 1 {
        out.push(lines.trace_none.clone());
    }
    out.join("\n")
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

pub(super) fn bargain_line(bargain: &Bargain, db: Option<&ChemDb>, line: &str) -> String {
    fill(
        line,
        &[
            ("units", &format!("{}", bargain.units.round() as u32)),
            ("reagent", &station::reagent_name(db, &bargain.reagent)),
            ("department", &format!("{:?}", bargain.department)),
        ],
    )
}

/// The panel for `device` now, with `result` (the answer to the last button)
/// under its header.
pub(super) fn view(
    world: &ConsoleWorld,
    progress: &AiProgress,
    station: &AiStation,
    target: Entity,
    device: &AiDevice,
    result: Option<String>,
) -> AiConsoleOpened {
    let script = &world.script;
    let lines = &script.lines;
    let db = world.db.as_deref();
    let title = fill(
        &lines.console_title,
        &[("where", &where_label(&device.spot, device.role))],
    );
    let core = device.role == DeviceRole::Core;
    let mut text: Vec<String> = Vec::new();
    let mut actions: Vec<(AiConsoleChoice, String)> = Vec::new();
    match mode(world, progress) {
        Mode::Online | Mode::Drift(_) => {
            text.push(lines.greeting.clone());
            if training(world) {
                text.push("Training connection. Station status reports supplies and injuries. Recipe advisory offers chemistry guidance; try the familiar Kelotane example here. In careers, department terminals also show their own work and JOYEUSE posts maintenance requests.".into());
            }
            if let Some(request) = station.request.as_ref().filter(|_| !training(world)) {
                text.push(station::open_line(script, request, db));
            }
            actions.push((AiConsoleChoice::Status, "Station status".into()));
            // The lab gets recipe advisories; every other terminal reports on
            // its own department; the core keeps to station status.
            if device.spot == LAB_TERMINAL {
                actions.push((AiConsoleChoice::Advisory, "Recipe advisory".into()));
            } else if let Some(department) = terminal_department(device) {
                actions.push((
                    AiConsoleChoice::Department,
                    super::readouts::label(department).into(),
                ));
            }
        }
        Mode::Rogue | Mode::Purge if !core => {
            text.push(lines.rogue_terminal.clone());
            if let Some(bargain) = progress.bargain.as_ref() {
                text.push(bargain_line(bargain, db, &lines.bargain_offer));
            }
            actions.push((AiConsoleChoice::Trace, "Trace the link".into()));
            actions.push((AiConsoleChoice::Bargain, "Request terms".into()));
            if progress.live(&device.spot) {
                actions.push((AiConsoleChoice::Isolate, "Pull isolation handle".into()));
            }
        }
        Mode::Rogue => {
            text.push(fill(
                &lines.rogue_core,
                &[("percent", &progress.percent(script).to_string())],
            ));
            if let Some(bargain) = progress.bargain.as_ref() {
                text.push(bargain_line(bargain, db, &lines.bargain_offer));
            }
            actions.push((AiConsoleChoice::Trace, "Trace the link".into()));
            actions.push((AiConsoleChoice::Bargain, "Request terms".into()));
            match progress.access {
                Access::None => text.push(lines.access_required.clone()),
                access => {
                    let how = match access {
                        Access::Authorized => "BRIDGE AUTHORIZATION",
                        _ => "PHYSICAL OVERRIDE",
                    };
                    text.push(fill(&lines.access_granted, &[("how", how)]));
                    text.push(lines.purge_ready.clone());
                    actions.push((AiConsoleChoice::BeginPurge, "Begin manual purge".into()));
                }
            }
        }
        Mode::Purge => {
            text.push(fill(
                &lines.rogue_core,
                &[("percent", &progress.percent(script).to_string())],
            ));
            let purge = &progress.purge;
            match purge.counter {
                Countermeasure::None => {
                    let stage = (purge.stage + 1).to_string();
                    let held = (purge.hold / script.purge.hold_seconds.max(0.1) * 100.0).min(100.0);
                    let state = if purge.holder.is_some() {
                        &lines.purge_hold
                    } else {
                        &lines.purge_paused
                    };
                    text.push(fill(state, &[("stage", &stage)]));
                    text.push(format!("Stage progress: {held:.0}%"));
                    actions.push((AiConsoleChoice::HoldPurge, "Run purge stage".into()));
                }
                Countermeasure::Thermal { .. } => text.push(lines.purge_thermal.clone()),
                Countermeasure::Shield => text.push(lines.purge_shield.clone()),
                Countermeasure::Choice => {
                    text.push(script.choice_line());
                    actions.push((AiConsoleChoice::Wipe, "WIPE".into()));
                    actions.push((AiConsoleChoice::Restore, "RESTORE".into()));
                }
            }
            actions.push((AiConsoleChoice::Trace, "Trace the link".into()));
        }
        Mode::Lockdown => text.push(lines.lockdown_console.clone()),
    }
    if let Some(result) = result {
        text.push(String::new());
        text.push(result);
    }
    if !training(world) && !matches!(mode(world, progress), Mode::Lockdown) {
        actions.extend([
            (AiConsoleChoice::Role, "What is your role?".into()),
            (AiConsoleChoice::Request, "Why this request?".into()),
            (AiConsoleChoice::History, "What do you remember?".into()),
        ]);
        if matches!(mode(world, progress), Mode::Rogue | Mode::Purge) {
            actions.push((AiConsoleChoice::Transfer, "Why transfer command?".into()));
        }
    }
    AiConsoleOpened {
        target,
        title,
        text: text.join("\n"),
        actions,
        session: 0,
    }
}

#[derive(SystemParam)]
pub(super) struct Actors<'w, 's> {
    chemists: Query<'w, 's, (Entity, &'static Chemist)>,
    bodies: Query<'w, 's, (&'static Transform, &'static Body)>,
    solids: Query<'w, 's, (Entity, &'static Transform, &'static Solid)>,
}

impl Actors<'_, '_> {
    pub(super) fn reach(&self, client: ClientId, device: Entity, target: Vec3) -> Option<Entity> {
        valid_action(
            client,
            device,
            target,
            &self.chemists,
            &self.bodies,
            &self.solids,
            crate::interaction::REACH,
        )
    }
}

/// Opens a console on a terminal or the core, or pulls the handle on a seized
/// vent, camera or hub.
#[allow(clippy::too_many_arguments)]
pub(super) fn open(
    mut requests: MessageReader<FromClient<InteractRequested>>,
    world: ConsoleWorld,
    actors: Actors,
    mut progress: ResMut<AiProgress>,
    mut station: ResMut<AiStation>,
    mut sessions: ResMut<Sessions>,
    devices: Query<(&AiDevice, &Transform)>,
    mut replies: MessageWriter<ToClients<AiConsoleOpened>>,
    mut radio: ResMut<RadioLog>,
) {
    let hostile = !training(&world) && hostile(world.campaign.as_deref(), &progress);
    for request in requests.read() {
        let Ok((device, at)) = devices.get(request.target) else {
            continue;
        };
        let Some(player) = actors.reach(request.client_id, request.target, at.translation) else {
            continue;
        };
        if device.role.has_console() {
            if sessions
                .active
                .iter()
                .any(|s| s.client == request.client_id && progress.purge.holder == Some(s.player))
            {
                progress.purge.holder = None;
            }
            let session = sessions.begin(request.client_id, player, request.target);
            if !training(&world) {
                progress.consoles_opened = progress.consoles_opened.saturating_add(1);
            }
            let mut result = None;
            // A seized terminal turns on whoever opens it.
            if hostile && world.script.console_retaliation {
                if let Some(fixture) = progress
                    .fixtures
                    .iter_mut()
                    .find(|fixture| fixture.spot == device.spot && fixture.live())
                {
                    if matches!(fixture.attack, AttackPhase::Cooldown { .. }) {
                        fixture.attack = AttackPhase::Cooldown { left: 0.0 };
                        result = Some(world.script.lines.retaliation.clone());
                    }
                }
            }
            if !training(&world) && station.ambient_in <= 0.0 {
                let phase = if mode(&world, &progress) == Mode::Online {
                    dialogue::Phase::Online
                } else {
                    dialogue::Phase::of(&progress, &world.script, &station)
                };
                if let Some(line) = station.say(&world.script, phase, dialogue::Event::Ambient) {
                    station.ambient_in = 90.0;
                    radio.push(ops_line(&world.script, line).ambient());
                }
            }
            let mut screen = view(
                &world,
                &progress,
                &station,
                request.target,
                device,
                result.clone(),
            );
            screen.session = session;
            if let Some(session) = sessions
                .active
                .iter_mut()
                .find(|s| s.client == request.client_id)
            {
                session.answer = result;
                session.last_text = screen.text.clone();
                session.state = Some(screen_state(&progress));
                session.refresh_in = 1.0;
            }
            replies.write(ToClients {
                targets: SendTargets::Single(request.client_id),
                message: screen,
            });
        } else if hostile && network::isolate(&mut progress, &world.script, &device.spot) {
            notice_isolation(
                &world.script,
                &mut progress,
                at.translation,
                &device.spot,
                &mut radio,
                &mut station,
            );
        }
    }
}

/// The AI noticing an isolation: it says so, and leans its next seizure here.
fn notice_isolation(
    script: &AiScript,
    progress: &mut AiProgress,
    at: Vec3,
    spot: &str,
    radio: &mut RadioLog,
    station: &mut AiStation,
) {
    progress.pull = Some(at.to_array());
    let operational = fill(
        &script.lines.isolation_notice,
        &[("where", &fixture_room(spot))],
    );
    let response = station.response(
        script,
        dialogue::Phase::Hostile,
        dialogue::Event::Isolation,
        &operational,
    );
    radio.push(ops_line(script, response).urgent());
}

#[allow(clippy::too_many_arguments)]
pub(super) fn act(
    mut requests: MessageReader<FromClient<AiConsoleAction>>,
    mut world: ConsoleWorld,
    actors: Actors,
    mut progress: ResMut<AiProgress>,
    mut station: ResMut<AiStation>,
    mut sessions: ResMut<Sessions>,
    devices: Query<(&AiDevice, &Transform)>,
    mut replies: MessageWriter<ToClients<AiConsoleUpdated>>,
    mut radio: ResMut<RadioLog>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let mut rng = rand::rng();
    for request in requests.read() {
        if !sessions.active.iter().any(|s| {
            s.client == request.client_id && s.target == request.target && s.id == request.session
        }) {
            continue;
        }
        let Ok((device, at)) = devices.get(request.target) else {
            continue;
        };
        if !device.role.has_console() {
            continue;
        }
        let Some(player) = actors.reach(request.client_id, request.target, at.translation) else {
            continue;
        };
        if training(&world)
            && (device.spot != LAB_TERMINAL
                || !matches!(
                    request.choice,
                    AiConsoleChoice::Status | AiConsoleChoice::Advisory
                ))
        {
            continue;
        }
        let current = mode(&world, &progress);
        let corrupt = match current {
            Mode::Drift(chance) => chance,
            _ => 0.0,
        };
        let core = device.role == DeviceRole::Core;
        // A valid session and reachable device are required before any beep.
        // The reply text alone is not a success signal: starting a purge has
        // no custom text, while a refused takeover has a useful explanation.
        let mut feedback = Sfx::TerminalDeny;
        let result: Option<String> = match (request.choice, current) {
            (
                AiConsoleChoice::Role | AiConsoleChoice::Request | AiConsoleChoice::History,
                Mode::Online | Mode::Drift(_) | Mode::Rogue | Mode::Purge,
            )
            | (AiConsoleChoice::Transfer, Mode::Rogue | Mode::Purge) => {
                feedback = Sfx::TerminalPrompt;
                let phase = if current == Mode::Online {
                    dialogue::Phase::Online
                } else {
                    dialogue::Phase::of(&progress, &world.script, &station)
                };
                let event = match request.choice {
                    AiConsoleChoice::Role => dialogue::Event::Role,
                    AiConsoleChoice::History => dialogue::Event::History,
                    AiConsoleChoice::Transfer => dialogue::Event::Transfer,
                    _ if station.request.is_none() && progress.bargain.is_none() => {
                        dialogue::Event::NoRequest
                    }
                    _ => dialogue::Event::Request,
                };
                let answer = station.say(&world.script, phase, event);
                if request.choice == AiConsoleChoice::Request {
                    let details = station
                        .request
                        .as_ref()
                        .map(|r| station::open_line(&world.script, r, world.db.as_deref()))
                        .or_else(|| {
                            progress.bargain.as_ref().map(|b| {
                                bargain_line(
                                    b,
                                    world.db.as_deref(),
                                    &world.script.lines.bargain_offer,
                                )
                            })
                        });
                    Some(
                        [details, answer]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                } else {
                    answer
                }
            }
            (AiConsoleChoice::Status, Mode::Online | Mode::Drift(_)) => {
                feedback = Sfx::TerminalPrompt;
                Some(status(&world, corrupt, &mut rng))
            }
            (AiConsoleChoice::Advisory, Mode::Online | Mode::Drift(_))
                if device.spot == LAB_TERMINAL =>
            {
                feedback = Sfx::TerminalPrompt;
                Some(advisory(&mut world, &mut station, corrupt, &mut rng))
            }
            (AiConsoleChoice::Department, Mode::Online | Mode::Drift(_)) => {
                terminal_department(device).map(|department| {
                    feedback = Sfx::TerminalPrompt;
                    let wrong = rng.random::<f32>() < corrupt;
                    world.departments.readout(department, wrong, &mut rng)
                })
            }
            (AiConsoleChoice::Trace, Mode::Rogue | Mode::Purge) => {
                feedback = Sfx::TerminalPrompt;
                Some(trace(&world.script, &progress))
            }
            (AiConsoleChoice::Bargain, Mode::Rogue | Mode::Purge) => {
                let offer = offer_bargain(&world, &mut progress, &station, &mut rng);
                if progress.bargain.is_some() {
                    feedback = Sfx::TerminalConfirm;
                }
                Some(offer)
            }
            (AiConsoleChoice::Isolate, Mode::Rogue | Mode::Purge) if !core => {
                if network::isolate(&mut progress, &world.script, &device.spot) {
                    feedback = Sfx::TerminalConfirm;
                    notice_isolation(
                        &world.script,
                        &mut progress,
                        at.translation,
                        &device.spot,
                        &mut radio,
                        &mut station,
                    );
                    Some("The isolation handle locks down. The terminal goes dark.".into())
                } else {
                    None
                }
            }
            (AiConsoleChoice::BeginPurge, Mode::Rogue)
                if core && progress.access != Access::None =>
            {
                feedback = Sfx::TerminalProcessing;
                progress.phase = AiPhase::Purge;
                progress.purge = Purge {
                    heat_in: world.script.purge.heat_burst_seconds,
                    holder: Some(player),
                    ..default()
                };
                None
            }
            (AiConsoleChoice::HoldPurge, Mode::Purge)
                if core && progress.purge.counter == Countermeasure::None =>
            {
                if progress.purge.holder.is_none_or(|holder| holder == player) {
                    feedback = if progress.purge.holder.is_none() {
                        Sfx::TerminalProcessing
                    } else {
                        Sfx::TerminalConfirm
                    };
                    progress.purge.holder = Some(player);
                    None
                } else {
                    Some("Another chemist is operating this purge stage. Wait for them to release the console.".into())
                }
            }
            (AiConsoleChoice::Wipe | AiConsoleChoice::Restore, Mode::Purge)
                if core && progress.purge.counter == Countermeasure::Choice =>
            {
                feedback = Sfx::TerminalSuccess;
                let (ending, line) = if request.choice == AiConsoleChoice::Wipe {
                    (AiEnding::Wiped, world.script.lines.purge_wiped.clone())
                } else {
                    (
                        AiEnding::Restored,
                        world.script.lines.purge_restored.clone(),
                    )
                };
                progress.shut_down();
                station.after_purge(&world.script, ending);
                let event = if ending == AiEnding::Restored {
                    dialogue::Event::Restored
                } else {
                    dialogue::Event::Wiped
                };
                let line = station.response(&world.script, dialogue::Phase::Online, event, &line);
                radio.push(
                    ops_line(&world.script, line.clone())
                        .station_wide()
                        .positive(),
                );
                Some(line)
            }
            _ => None,
        };
        if let Some(sounds) = &mut sounds {
            sounds.write(EmitWorldSfx::new(feedback, at.translation));
        }
        let mut screen = view(
            &world,
            &progress,
            &station,
            request.target,
            device,
            result.clone(),
        );
        screen.session = request.session;
        if let Some(session) = sessions
            .active
            .iter_mut()
            .find(|s| s.client == request.client_id)
        {
            session.answer = result;
            session.last_text = screen.text.clone();
            session.refresh_in = 1.0;
            session.state = Some(screen_state(&progress));
        }
        replies.write(ToClients {
            targets: SendTargets::Single(request.client_id),
            message: AiConsoleUpdated(screen),
        });
    }
}

/// Makes (or repeats) the AI's offer: a reagent for a department.
fn offer_bargain(
    world: &ConsoleWorld,
    progress: &mut AiProgress,
    station: &AiStation,
    rng: &mut impl Rng,
) -> String {
    let script = &world.script;
    let db = world.db.as_deref();
    if let Some(bargain) = progress.bargain.as_ref() {
        return bargain_line(bargain, db, &script.lines.bargain_offer)
            + "\n"
            + &script.lines.bargain_pending;
    }
    let Some(def) = script.bargains.choose(rng) else {
        return script.lines.trace_none.clone();
    };
    let held = network::seized_departments(progress);
    let department = held
        .choose(rng)
        .copied()
        .unwrap_or(*Department::ALL.choose(rng).expect("departments exist"));
    let bargain = Bargain {
        reagent: def.reagent.clone(),
        units: def.units as f32,
        department,
        honest: rng.random::<f32>() < station.trust,
        left: script.bargain_seconds,
    };
    let line = bargain_line(&bargain, db, &script.lines.bargain_offer);
    progress.bargain = Some(bargain);
    line
}
