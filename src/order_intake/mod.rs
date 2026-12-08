//! Hearing a request is separate from accepting responsibility for it.
//! Pending payloads never replicate and cannot be consumed by delivery systems.

#[cfg(debug_assertions)]
mod playtest;
pub mod queue;
#[cfg(test)]
mod tests;
pub(crate) mod ui;

use crate::{
    arc::{Campaign, CampaignId},
    body::{Bloodstream, Body},
    crew::{Ambient, CrewMember, CrewRoute},
    interaction::Interactable,
    orders::{Order, Shift},
    player::Chemist,
    AppState,
};
use bevy::ecs::{entity::MapEntities, system::SystemParam};
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

pub const WAITING_LIMIT: usize = 2;
/// Requests open at once, heard or accepted, so the counter never floods: a
/// reopened lab meets its backlog one slot at a time, not all at once.
pub const OPEN_LIMIT: usize = 3;
/// The same during the director's opening (`arc::director::opening`): one job
/// at a time, so a new lab learns the loop on one request before the next
/// walks in. Not scaled by headcount.
pub const OPENING_OPEN_LIMIT: usize = 1;
pub const GREETING_SECONDS: f32 = 180.0;
pub const REMINDER_SECONDS: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RequestSource {
    Ordinary,
    Specific,
    Antagonist,
    Addiction,
    Counter,
    Cult,
    Obsessed,
    Quack,
    Smuggler,
    Saboteur,
    Botanist,
    BentGuard,
    Security,
    MedicalCase,
    /// A worker sent for a remedy: an Engineering tech for a fault or a
    /// fouled scrubber filter, or a botanist for a troubled bed. Named for
    /// its first user; saves store the variant index, so it is not renamed.
    Engineering,
    /// Someone wanting something for themselves (`RequestDef::personal`).
    /// Last on purpose: saves store the variant index.
    Personal,
    /// A real shortage on Medical's medicine shelf. Appended for save compatibility.
    MedicalStock,
    /// A department whose store ran out with nothing on its way from its
    /// supply intake: Botany's nutrient tank, Security's restraint kit.
    /// Appended for save compatibility.
    Restock,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestContext {
    pub id: u64,
    pub source: RequestSource,
    pub campaign: Option<CampaignId>,
    pub greeting: GreetingKind,
    pub step: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GreetingKind {
    Ordinary,
    Campaign,
}

#[derive(Resource, Default)]
pub struct IntakeState {
    next_id: u64,
    next_acceptance: u64,
    reserved: HashSet<String>,
    // A blocked source keeps its place, rather than losing to plugin order.
    due: VecDeque<(RequestSource, f64)>,
    /// Copied from `Shift` each frame: `Intake` cannot read `Shift` itself,
    /// because its callers hold `ResMut<Shift>`.
    opening: bool,
}

impl IntakeState {
    /// Keeps restored orders from colliding with fresh ones: a reloaded save
    /// re-seeds both counters past everything it brought back, so request ids
    /// stay unique and `AcceptedOrder::sequence` keeps its queue ordering.
    pub fn resume_after(&mut self, request_id: u64, acceptance: u64) {
        self.next_id = self.next_id.max(request_id);
        self.next_acceptance = self.next_acceptance.max(acceptance);
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub struct Intake<'w, 's> {
    state: Option<ResMut<'w, IntakeState>>,
    time: Res<'w, Time>,
    campaign: Option<Res<'w, Campaign>>,
    pending: Query<'w, 's, &'static CrewMember, With<PendingOrder>>,
    accepted: Query<'w, 's, (), With<AcceptedOrder>>,
    witnesses: Query<'w, 's, (), With<crate::arc::witness_visit::WitnessVisit>>,
    people: Query<
        'w,
        's,
        (
            &'static CrewMember,
            Has<Ambient>,
            Has<crate::social::NpcCommitment>,
            Option<&'static Body>,
            Option<&'static Bloodstream>,
        ),
    >,
}

impl Intake<'_, '_> {
    pub fn available(&self, name: &str) -> bool {
        !self
            .state
            .as_ref()
            .is_some_and(|s| s.reserved.contains(name))
            && self.people.iter().filter(|(p, ..)| p.name == name).all(
                |(_, ambient, committed, body, blood)| {
                    ambient
                        && !committed
                        && !body.is_some_and(|b| b.0.collapsed)
                        && !blood.is_some_and(|b| b.0.incapacitated())
                },
            )
    }

    /// Called only after a source has a due, feasible request. Retrying a blocked
    /// admission never advances content and never banks multiple missed visits.
    ///
    /// `campaign_related` ties the request to the one legacy arc the illicit
    /// economy serves (`arc::aid_beneficiary`), or to none. A request that
    /// belongs to a known arc uses [`Self::admit_for`].
    pub fn admit(
        &mut self,
        source: RequestSource,
        name: &str,
        timer: &mut Timer,
        campaign_related: bool,
    ) -> Option<RequestContext> {
        let campaign = campaign_related
            .then(|| {
                self.campaign
                    .as_deref()
                    .and_then(crate::arc::aid_beneficiary)
            })
            .flatten();
        self.admit_with(source, name, timer, campaign)
    }

    /// [`Self::admit`] for a request that belongs to arc `campaign`; it lapses
    /// when that arc resolves.
    pub fn admit_for(
        &mut self,
        source: RequestSource,
        name: &str,
        timer: &mut Timer,
        campaign: CampaignId,
    ) -> Option<RequestContext> {
        let live = self
            .campaign
            .as_deref()
            .and_then(|roster| roster.active_by_id(campaign))
            .is_some_and(|arc| arc.outcome.is_none());
        self.admit_with(source, name, timer, live.then_some(campaign))
    }

    fn admit_with(
        &mut self,
        source: RequestSource,
        name: &str,
        timer: &mut Timer,
        campaign: Option<CampaignId>,
    ) -> Option<RequestContext> {
        let greeting = if campaign.is_some() {
            GreetingKind::Campaign
        } else {
            GreetingKind::Ordinary
        };
        if !self.available(name) {
            *timer = Timer::from_seconds(0.5, TimerMode::Once);
            return None;
        }
        let live: HashSet<_> = self.pending.iter().map(|m| m.name.clone()).collect();
        let witnesses = self.witnesses.iter().count();
        let Some(state) = self.state.as_mut() else {
            // Isolated content tests need no scheduling service.
            return Some(RequestContext {
                id: 1,
                source,
                campaign,
                greeting,
                step: None,
            });
        };
        // A store that ran out waits for a free place with one to spare: a
        // casualty or a fault must never find the window full of restocks.
        // Checked before it queues, so a restock held back holds nobody else.
        if matches!(source, RequestSource::Restock | RequestSource::MedicalStock)
            && live.union(&state.reserved).count() + witnesses + 1 >= WAITING_LIMIT
        {
            *timer = Timer::from_seconds(0.5, TimerMode::Once);
            return None;
        }
        let now = self.time.elapsed_secs_f64();
        let eligibility_grace = (self.time.delta_secs_f64() * 4.0).max(2.0);
        state
            .due
            .retain(|(_, seen)| now - *seen < eligibility_grace);
        if let Some((_, seen)) = state.due.iter_mut().find(|(s, _)| *s == source) {
            *seen = now;
        } else {
            state.due.push_back((source, now));
        }
        let unheard = live.union(&state.reserved).count();
        let open_limit = if state.opening {
            OPENING_OPEN_LIMIT
        } else {
            OPEN_LIMIT
        };
        // A witness asks for nothing, so takes a place at the window but not
        // a job: it counts against the room, never against the order cap.
        if unheard + witnesses >= WAITING_LIMIT
            || unheard + self.accepted.iter().count() >= open_limit
            || state.due.front().is_some_and(|(s, _)| *s != source)
        {
            *timer = Timer::from_seconds(0.5, TimerMode::Once);
            return None;
        }
        state.due.pop_front();
        state.reserved.insert(name.to_string());
        state.next_id += 1;
        Some(RequestContext {
            id: state.next_id,
            source,
            campaign,
            greeting,
            step: None,
        })
    }

    /// Releases a same-frame admission when its caller could not complete the
    /// promised spawn or resident handoff. Without this, one failed linked
    /// Medical requester could occupy the intake's private name reservation
    /// until the session ended.
    pub fn cancel_admission(&mut self, name: &str) {
        if let Some(state) = self.state.as_mut() {
            state.reserved.remove(name);
        }
    }
}

#[derive(Component)]
#[require(AwaitingConversation)]
pub struct PendingOrder {
    pub order: Order,
    pub context: RequestContext,
    pub waited: f32,
    unroutable: f32,
    greeted: bool,
    reminded: bool,
    pub extra_dialogue: Vec<String>,
}

impl PendingOrder {
    pub fn new(order: Order, context: RequestContext) -> Self {
        Self {
            order,
            context,
            waited: 0.0,
            unroutable: 0.0,
            greeted: false,
            reminded: false,
            extra_dialogue: vec![],
        }
    }
}

#[derive(Component, Default, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AwaitingConversation {
    pub id: u64,
    pub arrived: bool,
}

#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AcceptedOrder {
    pub sequence: u64,
}

#[derive(Asset, TypePath, Deserialize)]
pub struct GreetingScript {
    pub ordinary: Vec<String>,
    pub campaign: Vec<String>,
    pub ordinary_reminders: Vec<String>,
    pub campaign_reminders: Vec<String>,
}
type Script = crate::threat::Authored<GreetingScript>;

fn greeting(script: &GreetingScript, campaign: bool, reminder: bool, id: u64) -> String {
    let pool = match (campaign, reminder) {
        (false, false) => &script.ordinary,
        (true, false) => &script.campaign,
        (false, true) => &script.ordinary_reminders,
        (true, true) => &script.campaign_reminders,
    };
    pool.get(id as usize % pool.len().max(1))
        .cloned()
        .unwrap_or_else(|| "Chemist, could you come to the window?".into())
}

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct OpenOrderConversation {
    #[entities]
    pub target: Entity,
    pub id: u64,
}
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct AcceptOrder {
    #[entities]
    pub target: Entity,
    pub id: u64,
}
/// The chemist heard the request and said no: the visitor leaves, costing
/// what ignoring them would have.
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct RejectOrder {
    #[entities]
    pub target: Entity,
    pub id: u64,
}
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct OrderConversationOpened {
    #[entities]
    pub target: Entity,
    pub id: u64,
    pub name: String,
    pub role: String,
    pub explanation: String,
    pub requirements: String,
    pub patience: f32,
    /// A witness telling the lab what they saw, not a request: nothing to
    /// accept, only to hear (`arc::witness_visit`).
    pub report: bool,
}

#[derive(Component, Default)]
pub(crate) struct HeardRequests(HashSet<(Entity, u64)>);

pub struct OrderIntakePlugin;
impl Plugin for OrderIntakePlugin {
    fn build(&self, app: &mut App) {
        #[cfg(debug_assertions)]
        if std::env::args().any(|arg| arg == "--order-playtest") {
            playtest::install(app);
        }
        app.init_resource::<IntakeState>()
            .add_plugins(crate::threat::ScriptPlugin::<GreetingScript>::new(
                "data/station.greetings.ron",
                "greetings.ron",
            ))
            .add_mapped_client_message::<OpenOrderConversation>(Channel::Ordered)
            .add_mapped_client_message::<AcceptOrder>(Channel::Ordered)
            .add_mapped_client_message::<RejectOrder>(Channel::Ordered)
            .add_mapped_server_message::<OrderConversationOpened>(Channel::Ordered)
            .add_systems(
                PreUpdate,
                clear_frame_reservations.run_if(crate::net::is_authority),
            )
            .add_systems(
                Update,
                (
                    update_pending,
                    open_conversations,
                    accept_orders,
                    reject_orders,
                )
                    .chain()
                    .run_if(crate::net::is_authority)
                    .run_if(in_state(AppState::Playing)),
            )
            .add_plugins((queue::OrderQueuePlugin, ui::OrderConversationUiPlugin));
    }
}

pub(crate) fn clear_frame_reservations(mut state: ResMut<IntakeState>, shift: Option<Res<Shift>>) {
    state.reserved.clear();
    state.opening = shift.is_some_and(|shift| crate::arc::director::opening(&shift));
}

#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)]
fn update_pending(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    mut shift: ResMut<Shift>,
    mut cult: Option<ResMut<crate::cult::CultProgress>>,
    nav: Option<Res<crate::nav::NavGraph>>,
    mut radio: ResMut<crate::radio::RadioLog>,
    mut pending: Query<(
        Entity,
        &CrewMember,
        &mut PendingOrder,
        &mut AwaitingConversation,
        &mut CrewRoute,
        Option<&queue::QueuePosition>,
        Option<&Body>,
        Option<&Bloodstream>,
        &Transform,
    )>,
) {
    for (entity, member, mut request, mut visible, mut route, place, body, blood, at) in
        &mut pending
    {
        let obsolete = request.context.campaign.is_some_and(|id| {
            !campaign
                .as_deref()
                .is_some_and(|c| c.active_by_id(id).is_some_and(|a| a.outcome.is_none()))
        });
        let unable =
            body.is_some_and(|b| b.0.collapsed) || blood.is_some_and(|b| b.0.incapacitated());
        let abandoned = route.phase == crate::crew::CrewPhase::Leaving;
        let ended_step = request.context.source == RequestSource::Cult
            && request
                .context
                .step
                .is_some_and(|step| cult.as_ref().is_some_and(|p| p.next_stage != step));
        let no_path = place.is_some_and(|p| {
            nav.as_ref()
                .is_some_and(|n| n.path(at.translation, p.target).is_none())
        });
        request.unroutable = if no_path {
            request.unroutable + time.delta_secs()
        } else {
            0.0
        };
        if obsolete
            || ended_step
            || unable
            || abandoned
            || route.routing_failed()
            || request.unroutable >= 10.0
        {
            if request.context.source == RequestSource::Security {
                warn!(
                    "Security approach withdrawn by intake: npc={} position={:?} target={:?} reached={} phase={:?} moving={} routing_failed={} unroutable={:.2} obsolete={} ended_step={} incapacitated={} leaving={}",
                    member.name, at.translation, place.map(|p| p.target),
                    place.is_some_and(|p| p.reached), route.phase, route.is_moving(),
                    route.routing_failed(), request.unroutable, obsolete, ended_step, unable, abandoned,
                );
            }
            release_script(&request.context, &mut cult);
            withdraw(&mut commands, entity, &mut route);
            continue;
        }
        let arrived = place.is_some_and(|p| p.reached);
        if visible.id != request.context.id || visible.arrived != arrived {
            *visible = AwaitingConversation {
                id: request.context.id,
                arrived,
            };
        }
        if !arrived && !request.greeted {
            continue;
        }
        request.waited += time.delta_secs();
        let remind = request.waited >= REMINDER_SECONDS && !request.reminded;
        if !request.greeted || remind {
            if let Some(script) = script.as_deref() {
                let line = greeting(
                    script,
                    request.context.greeting == GreetingKind::Campaign,
                    request.greeted,
                    request.context.id,
                );
                crate::speech::say(
                    &mut commands,
                    entity,
                    line.clone(),
                    crate::speech::SpeechTone::Neutral,
                );
                radio.push(
                    crate::radio::RadioEntry::new(crate::radio::channel_for(&member.role), line)
                        .speaker(&member.name),
                );
                if request.greeted {
                    request.reminded = true;
                }
                request.greeted = true;
            }
        }
        if request.waited >= GREETING_SECONDS {
            turned_away(&mut shift, member, request.context.source);
            radio.push(
                crate::radio::RadioEntry::new(
                    crate::radio::channel_for(&member.role),
                    "Couldn't get a moment at the window. I'll come back another time.",
                )
                .speaker(&member.name),
            );
            release_script(&request.context, &mut cult);
            withdraw(&mut commands, entity, &mut route);
        }
    }
}

/// What sending a visitor off unserved costs, whether they were ignored or
/// refused: a little of that person's goodwill. A personal ask is optional,
/// and Security's approach is its own business, so neither costs anything.
fn turned_away(shift: &mut Shift, member: &CrewMember, source: RequestSource) {
    if !matches!(source, RequestSource::Security | RequestSource::Personal) {
        shift.adjust_npc(&member.name, -1);
    }
}

/// Sends a heard visitor away unserved. A department still short of supplies
/// will send someone again; the request is refused, not the need.
pub(crate) fn reject_orders(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<RejectOrder>>,
    access: ConversationAccess,
    mut heard: Query<&mut HeardRequests>,
    mut pending: Query<(
        &CrewMember,
        &PendingOrder,
        &AwaitingConversation,
        &mut CrewRoute,
    )>,
    mut shift: ResMut<Shift>,
    mut cult: Option<ResMut<crate::cult::CultProgress>>,
) {
    let mut rejected = HashSet::new();
    for request in requests.read() {
        let Some(player) = access.player(request.client_id, request.target) else {
            continue;
        };
        let Ok(mut history) = heard.get_mut(player) else {
            continue;
        };
        let key = (request.target, request.id);
        if !history.0.contains(&key) || rejected.contains(&request.target) {
            continue;
        }
        let Ok((member, pending, visible, mut route)) = pending.get_mut(request.target) else {
            continue;
        };
        if pending.context.source == RequestSource::Security
            || pending.context.id != request.id
            || !visible.arrived
        {
            continue;
        }
        rejected.insert(request.target);
        history.0.remove(&key);
        turned_away(&mut shift, member, pending.context.source);
        release_script(&pending.context, &mut cult);
        withdraw(&mut commands, request.target, &mut route);
    }
}

fn release_script(context: &RequestContext, cult: &mut Option<ResMut<crate::cult::CultProgress>>) {
    if context.source == RequestSource::Cult {
        if let Some(cult) = cult.as_mut() {
            if cult.offered_stage == context.step {
                cult.offered_stage = None;
            }
        }
    }
}

/// Everything that makes someone a visitor with a request.
type Visit = (
    PendingOrder,
    AwaitingConversation,
    crate::orders::DevelopmentOrder,
    crate::orders::CounterOrder,
    crate::orders::HostileOrder,
    crate::orders::IllicitOrder,
    crate::orders::OrderUse,
    crate::orders::RetainsDelivery,
    queue::QueuePosition,
);

fn withdraw(commands: &mut Commands, entity: Entity, route: &mut CrewRoute) {
    commands
        .entity(entity)
        .remove::<Visit>()
        .insert(Interactable::new("Crew member"));
    route.leave();
}

/// Sends a visitor still waiting to be heard back the way they came, as if the
/// need had passed, with nothing owed either way. Does nothing once the
/// chemist has accepted the order, which then settles the ordinary way.
/// Deferred, so a caller needs no hold on anyone's route.
pub(crate) fn withdraw_unheard(commands: &mut Commands, visitor: Entity) {
    commands.queue(move |world: &mut World| {
        if world.get::<PendingOrder>(visitor).is_none() {
            return;
        }
        if let Some(mut route) = world.get_mut::<CrewRoute>(visitor) {
            route.leave();
        }
        world
            .entity_mut(visitor)
            .remove::<Visit>()
            .insert(Interactable::new("Crew member"));
    });
}

pub fn requirements(order: &Order, db: &crate::chem_data::ChemDb) -> String {
    let form = order
        .preferred_form
        .map_or_else(String::new, |form| format!(", {}", crate::orders::form_ask(form)));
    if let Some(remedy) = order.remedy {
        if remedy == crate::orders::Remedy::Analysis {
            return remedy.need();
        }
        return format!("{} {}{form}", order.amount, remedy.need());
    }
    let want = if order.specific {
        db.reagents.get(order.reagent).name.clone()
    } else {
        crate::orders::reference_category(db, order.reagent)
            .filter(|c| c.is_legitimately_orderable())
            .map(|c| c.want_phrase().to_string())
            .unwrap_or_else(|| db.reagents.get(order.reagent).name.clone())
    };
    let quality = if order.minimum_purity > 0.0 {
        format!(" — at least {:.0}% purity", order.minimum_purity * 100.0)
    } else {
        String::new()
    };
    format!("{} {}{}{form}", order.amount, want, quality)
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(crate) struct ConversationAccess<'w, 's> {
    actors: Query<
        'w,
        's,
        (
            Entity,
            &'static Chemist,
            &'static Transform,
            &'static Body,
            &'static Bloodstream,
        ),
    >,
    positions: Query<
        'w,
        's,
        (
            &'static Transform,
            Option<&'static Body>,
            Option<&'static Bloodstream>,
        ),
        Without<Chemist>,
    >,
    solids: Query<'w, 's, (&'static Transform, &'static crate::lab::Solid)>,
    windows: Query<'w, 's, (&'static crate::machines::Machine, &'static Transform)>,
}
impl ConversationAccess<'_, '_> {
    pub(crate) fn player(&self, client: ClientId, target: Entity) -> Option<Entity> {
        let (entity, _, at, body, blood) =
            self.actors.iter().find(|(_, c, ..)| c.client == client)?;
        let (target, target_body, target_blood) = self.positions.get(target).ok()?;
        if body.0.collapsed
            || blood.0.incapacitated()
            || target_body.is_some_and(|b| b.0.collapsed)
            || target_blood.is_some_and(|b| b.0.incapacitated())
        {
            return None;
        }
        if self.windows.iter().any(|(machine, _)| {
            machine.kind == crate::machines::MachineKind::DeliveryWindow
                && machine.access.visit(entity).is_some()
                && machine.operator_turn(entity).is_none()
        }) {
            return None;
        }
        // Through the glass: the chemist is working the delivery window this
        // visitor is standing at, so reach and line of sight do not apply.
        let through_window = self.windows.iter().any(|(machine, window)| {
            machine.kind == crate::machines::MachineKind::DeliveryWindow
                && machine.in_use_by == Some(entity)
                && at_window_front(window, target.translation)
        });
        if !through_window
            && (!crate::interaction::authority_target_in_reach(
                at.translation,
                target.translation,
                crate::interaction::REACH,
            ) || !crate::interaction::clear_line(
                at.translation + Vec3::Y * 0.65,
                target.translation + Vec3::Y * 0.65,
                &self.solids,
            ))
        {
            return None;
        }
        Some(entity)
    }
}

/// How far from a delivery window's public front someone can stand and still
/// be served through it: both greeting spots, a metre apart.
const WINDOW_FRONT_RADIUS: f32 = 2.0;

/// Whether someone at `visitor` is standing at the public front of the delivery
/// window rooted at `window`, a metre out along its local `-Z`.
pub(crate) fn at_window_front(window: &Transform, visitor: Vec3) -> bool {
    let front = window.translation - window.rotation * Vec3::Z;
    front.xz().distance(visitor.xz()) <= WINDOW_FRONT_RADIUS
}

pub(crate) fn open_conversations(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<OpenOrderConversation>>,
    access: ConversationAccess,
    pending: Query<(&CrewMember, &PendingOrder, &AwaitingConversation)>,
    mut heard: Query<&mut HeardRequests>,
    db: Res<crate::chem_data::ChemDb>,
    mut replies: MessageWriter<ToClients<OrderConversationOpened>>,
) {
    for request in requests.read() {
        let Some(player) = access.player(request.client_id, request.target) else {
            continue;
        };
        let Ok((member, pending, visible)) = pending.get(request.target) else {
            continue;
        };
        if pending.context.source == RequestSource::Security
            || pending.context.id != request.id
            || !visible.arrived
        {
            continue;
        }
        let key = (request.target, request.id);
        if let Ok(mut heard) = heard.get_mut(player) {
            heard.0.insert(key);
        } else {
            commands
                .entity(player)
                .insert(HeardRequests(HashSet::from([key])));
        }
        let explanation = std::iter::once(pending.order.plea.clone())
            .chain(pending.extra_dialogue.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n\n");
        replies.write(ToClients {
            targets: SendTargets::Single(request.client_id),
            message: OrderConversationOpened {
                target: request.target,
                id: request.id,
                name: member.name.clone(),
                role: member.role.clone(),
                explanation,
                requirements: requirements(&pending.order, &db),
                patience: pending.order.patience,
                report: false,
            },
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn accept_orders(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<AcceptOrder>>,
    mut intake: ResMut<IntakeState>,
    access: ConversationAccess,
    mut heard: Query<&mut HeardRequests>,
    mut pending: Query<(
        &CrewMember,
        &mut PendingOrder,
        &AwaitingConversation,
        Option<&crate::orders::RetainsDelivery>,
    )>,
    db: Res<crate::chem_data::ChemDb>,
    mut social: Option<ResMut<crate::social::SocialState>>,
    shift: Res<Shift>,
) {
    let mut accepted = HashSet::new();
    for request in requests.read() {
        let Some(player) = access.player(request.client_id, request.target) else {
            continue;
        };
        let Ok(mut history) = heard.get_mut(player) else {
            continue;
        };
        let key = (request.target, request.id);
        if !history.0.contains(&key) || accepted.contains(&request.target) {
            continue;
        }
        let Ok((member, pending, visible, retains)) = pending.get_mut(request.target) else {
            continue;
        };
        if pending.context.source == RequestSource::Security
            || pending.context.id != request.id
            || !visible.arrived
            || pending.waited >= GREETING_SECONDS
        {
            continue;
        }
        accepted.insert(request.target);
        history.0.remove(&key);
        let mut order = pending.order.clone();
        order.waited = 0.0;
        order.plea = std::iter::once(order.plea)
            .chain(pending.extra_dialogue.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n\n");
        intake.next_acceptance += 1;
        if let Some(social) = social.as_mut() {
            social.remember_dialogue(&member.name, &order.plea, Some(shift.station_age_seconds));
        }
        let mut visitor = commands.entity(request.target);
        visitor
            .remove::<(PendingOrder, AwaitingConversation, queue::QueuePosition)>()
            .remove::<crate::analysis_reports::AnalysisOrder>();
        if order.remedy == Some(crate::orders::Remedy::Analysis) {
            if let Some(sample) = retains.and_then(|retains| crate::orders::analysis_sample(&retains.request)) {
                visitor.insert(crate::analysis_reports::AnalysisOrder {
                    sequence: intake.next_acceptance,
                    sample: crate::analysis_reports::SampleId(sample),
                    returned: false,
                });
            }
        }
        visitor
            .insert((
                Interactable::new(format!(
                    "{} — hand over {}",
                    member.name,
                    requirements(&order, &db)
                )),
                order,
                AcceptedOrder {
                    sequence: intake.next_acceptance,
                },
                pending.context,
            ));
    }
}
