//! Short-lived world callouts and requests to analyze a particular vessel.
use bevy::ecs::{entity::MapEntities, query::QueryData, system::SystemParam};
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::analysis_reports::AnalyzerSnapshot;
use crate::blob::BlobSite;
use crate::body::{Bloodstream, Body};
use crate::containers::{Container, ContainerKind, InSlot, InSlotB, InSlotC, InventorySlot};
use crate::crew::CrewMember;
use crate::interaction::{authority_point_in_reach, clear_line, Interactable};
use crate::lab::tb::DecorationSpot;
use crate::lab::{AcousticOccluder, Solid};
use crate::labels::Label;
use crate::machines::{chemist_entity, incapacitated, slotted_machine, Machine};
use crate::net::is_authority;
use crate::net::lobby::{PingColor, SessionPingColors};
use crate::player::{display_name, Chemist, LocalPlayer, PlayerAccount};
use crate::produce::{Produce, ProduceCatalog};
use crate::utility_ai::{BotanyPlotState, BotanyWorkState, UtilitySpots};
use crate::AppState;

pub(crate) const PING_REACH: f32 = 30.0;
const PING_LIFETIME: f64 = 7.0;
const PING_INTERVAL: f64 = 0.8;
const MAX_PINGS_PER_PLAYER: usize = 5;
const SAME_SPOT_DISTANCE: f32 = 0.75;
const MOVE_NOTICE_LIFETIME: f64 = 4.0;

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub(crate) struct PingRequested {
    pub point: Vec3,
    #[entities]
    pub target: Option<Entity>,
    /// Static map decorations have no shared entity ID. Match the authored origin.
    pub decoration: Option<Vec3>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PingSubject {
    Object(String),
    Npc(String),
}

impl PingSubject {
    pub fn name(&self) -> &str {
        match self {
            Self::Object(name) | Self::Npc(name) => name,
        }
    }
}

#[derive(Component, Clone, Serialize, Deserialize, MapEntities)]
pub(crate) struct WorldPing {
    #[entities]
    pub sender: Entity,
    #[entities]
    pub target: Option<Entity>,
    pub point: Vec3,
    pub offset: Vec3,
    pub subject: Option<PingSubject>,
    pub color: PingColor,
}

impl WorldPing {
    pub fn npc(&self) -> Option<Entity> {
        self.target
            .filter(|_| matches!(self.subject, Some(PingSubject::Npc(_))))
    }
}

pub(crate) fn ping_in_view_range(eye: Vec3, anchor: Vec3) -> bool {
    eye.distance_squared(anchor) <= PING_REACH.powi(2)
}

pub(crate) fn npc_ping_anchor(root: Vec3, blood: Option<&Bloodstream>) -> Vec3 {
    let down = blood.is_some_and(|blood| {
        blood.0.incapacitated() || blood.0.knocked_down() || blood.0.appears_dead()
    });
    root + Vec3::Y * if down { -0.48 } else { 0.88 }
}

#[derive(Clone, Copy)]
enum PingAnchor {
    Object(Entity),
    Decoration(Entity),
    Point(Vec3),
}

impl PingAnchor {
    fn matches(self, other: Self) -> bool {
        match (self, other) {
            (Self::Object(a), Self::Object(b)) | (Self::Decoration(a), Self::Decoration(b)) => {
                a == b
            }
            (Self::Point(a), Self::Point(b)) => a.distance_squared(b) <= SAME_SPOT_DISTANCE.powi(2),
            _ => false,
        }
    }
}

#[derive(Component, Clone, Copy)]
struct PlacedPing {
    anchor: PingAnchor,
    expires: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ContainerMove {
    Loaded,
    Swapped,
    Staged,
    Took,
    Advanced,
}

#[derive(Message, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, MapEntities)]
pub(crate) struct ContainerMoved {
    #[entities]
    pub station: Entity,
    #[entities]
    pub actor: Entity,
    pub kind: ContainerKind,
    pub action: ContainerMove,
}

#[derive(Resource, Default)]
pub(crate) struct RecentContainerMove(pub Option<(ContainerMoved, f64)>);

pub(crate) fn container_moved(
    commands: &mut Commands,
    station: Entity,
    actor: Entity,
    kind: ContainerKind,
    action: ContainerMove,
) {
    commands.queue(move |world: &mut World| {
        if !world.contains_resource::<Messages<ToClients<ContainerMoved>>>() {
            return;
        }
        let clients: Vec<_> = world
            .query::<(Entity, &Chemist)>()
            .iter(world)
            .filter(|(player, _)| {
                world
                    .get::<Machine>(station)
                    .is_some_and(|machine| machine.access.visit(*player).is_some())
            })
            .map(|(player, chemist)| (player, chemist.client))
            .collect();
        if clients.iter().all(|(player, _)| *player == actor) {
            return;
        }
        let mut messages = world.resource_mut::<Messages<ToClients<ContainerMoved>>>();
        for (_, client) in clients {
            messages.write(ToClients {
                targets: SendTargets::Single(client),
                message: ContainerMoved {
                    station,
                    actor,
                    kind,
                    action,
                },
            });
        }
    });
}

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub(crate) struct BatchHandoffRequested {
    #[entities]
    pub item: Entity,
    #[entities]
    pub recipient: Entity,
}

#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub(crate) struct DismissBatchHandoff {
    #[entities]
    pub item: Entity,
}

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MapEntities)]
pub(crate) struct AnalyzerHandoff {
    #[entities]
    pub item: Entity,
    #[entities]
    pub sender: Entity,
}

#[derive(Message, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum HandoffFeedback {
    Sent,
    Busy,
    Unavailable,
}

#[derive(Resource, Default)]
pub(crate) struct HandoffResult(pub Option<(HandoffFeedback, f64)>);

pub(crate) struct CoopSignalsPlugin;
impl Plugin for CoopSignalsPlugin {
    fn build(&self, app: &mut App) {
        app.add_mapped_client_message::<PingRequested>(Channel::Ordered)
            .add_mapped_server_message::<ContainerMoved>(Channel::Ordered)
            .add_mapped_client_message::<BatchHandoffRequested>(Channel::Ordered)
            .add_mapped_client_message::<DismissBatchHandoff>(Channel::Ordered)
            .add_server_message::<HandoffFeedback>(Channel::Ordered)
            .replicate::<AnalyzerHandoff>()
            .replicate::<WorldPing>()
            .init_resource::<RecentContainerMove>()
            .init_resource::<HandoffResult>()
            .add_systems(
                OnExit(AppState::Playing),
                |mut commands: Commands,
                 mut recent: ResMut<RecentContainerMove>,
                 mut result: ResMut<HandoffResult>| {
                    commands.remove_resource::<SessionPingColors>();
                    recent.0 = None;
                    result.0 = None;
                },
            )
            .add_systems(
                Update,
                (
                    (
                        manage_pings,
                        (maintain_handoffs, assign_handoffs)
                            .chain()
                            .after(crate::analysis_reports::scan),
                    )
                        .run_if(is_authority),
                    receive_container_moves,
                    receive_handoff_result,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

fn receive_handoff_result(
    time: Res<Time>,
    mut messages: MessageReader<HandoffFeedback>,
    mut result: ResMut<HandoffResult>,
) {
    let now = time.elapsed_secs_f64();
    if let Some(feedback) = messages.read().last() {
        result.0 = Some((*feedback, now + MOVE_NOTICE_LIFETIME));
    } else if result.0.is_some_and(|(_, expires)| expires <= now) {
        result.0 = None;
    }
}

fn receive_container_moves(
    time: Res<Time>,
    mut incoming: MessageReader<ContainerMoved>,
    players: Query<&crate::interaction::InteractionMode, With<LocalPlayer>>,
    mut latest: ResMut<RecentContainerMove>,
) {
    let now = time.elapsed_secs_f64();
    let station = players.iter().find_map(|mode| mode.claimed_machine());
    if latest
        .0
        .is_some_and(|(notice, expires)| Some(notice.station) != station || expires <= now)
    {
        latest.0 = None;
    }
    if let Some(notice) = incoming
        .read()
        .filter(|notice| Some(notice.station) == station)
        .last()
    {
        latest.0 = Some((*notice, now + MOVE_NOTICE_LIFETIME));
    }
}

#[derive(SystemParam)]
struct ActivePlayers<'w, 's> {
    chemists: Query<'w, 's, (Entity, &'static Chemist)>,
    positions: Query<'w, 's, &'static Transform, With<Chemist>>,
    bodies: Query<'w, 's, &'static Body>,
    blood: Query<'w, 's, &'static Bloodstream>,
}

impl ActivePlayers<'_, '_> {
    fn actor(&self, client: ClientId) -> Option<Entity> {
        chemist_entity(&self.chemists, client)
            .filter(|actor| !incapacitated(*actor, &self.bodies, &self.blood))
    }
}

#[derive(QueryData)]
struct PingObject {
    at: &'static GlobalTransform,
    crew: Option<&'static CrewMember>,
    account: Option<&'static PlayerAccount>,
    label: Option<&'static Label>,
    container: Option<&'static Container>,
    crop: Option<&'static Produce>,
    blob: Option<&'static BlobSite>,
    ritual_anchor: Option<&'static crate::cult::RitualAnchor>,
    ritual_focus: Has<crate::cult::RitualFocus>,
    breach: Has<crate::showdown::Breach>,
    cult_visual: Has<crate::cult::CultVisual>,
    interaction: Option<&'static Interactable>,
}

impl PingObjectItem<'_, '_> {
    fn contains_hit(&self, point: Vec3) -> bool {
        authority_point_in_reach(self.at.translation(), point, 2.25)
            || self.blob.is_some_and(|blob| {
                let (center, radius) =
                    crate::blob::contact_sphere(blob, &self.at.compute_transform());
                authority_point_in_reach(center, point, radius + 0.3)
            })
    }

    fn subject(&self, catalog: Option<&ProduceCatalog>) -> Option<PingSubject> {
        if let Some(crew) = self.crew {
            return Some(PingSubject::Npc(crew.name.clone()));
        }
        if let Some(account) = self.account {
            return Some(PingSubject::Object(display_name(account.0)));
        }
        if let Some(label) = self
            .label
            .map(|label| label.0.trim())
            .filter(|label| !label.is_empty())
        {
            return Some(PingSubject::Object(label.to_string()));
        }
        if let Some(blob) = self.blob {
            return Some(PingSubject::Object(format!("Blob · {}", blob.label())));
        }
        let name = if let Some(container) = self.container {
            container.kind.label()
        } else if let Some((crop, catalog)) = self.crop.zip(catalog) {
            &catalog.get(crop.0).name
        } else if let Some(anchor) = self.ritual_anchor {
            &anchor.name
        } else if self.ritual_focus {
            "Outer altar ward"
        } else if self.breach {
            if self.cult_visual {
                "Ritual focus"
            } else {
                "Breach"
            }
        } else {
            self.interaction?.label.as_str()
        };
        Some(PingSubject::Object(name.to_string()))
    }
}

#[derive(SystemParam)]
struct PingTargets<'w, 's> {
    objects: Query<'w, 's, PingObject, With<Replicated>>,
    blob_sites: Query<'w, 's, (&'static BlobSite, &'static GlobalTransform), With<Replicated>>,
    scenery: Query<
        'w,
        's,
        (Entity, &'static GlobalTransform, &'static DecorationSpot),
        With<WorldAssetRoot>,
    >,
    catalog: Option<Res<'w, ProduceCatalog>>,
    botany: Option<Res<'w, BotanyWorkState>>,
    spots: Option<Res<'w, UtilitySpots>>,
}

impl PingTargets<'_, '_> {
    fn on_blob_trace(&self, object: &PingObjectItem<'_, '_>, point: Vec3) -> bool {
        let Some((site, parent_index)) = object.blob.and_then(|site| Some((site, site.parent?)))
        else {
            return false;
        };
        self.blob_sites.iter().any(|(parent, at)| {
            parent.campaign == site.campaign
                && parent.index == parent_index
                && crate::blob::trace_contains(
                    site,
                    &object.at.compute_transform(),
                    parent,
                    &at.compute_transform(),
                    point,
                )
        })
    }

    fn decoration_at(&self, origin: Vec3, point: Vec3) -> Option<(Entity, &DecorationSpot)> {
        let (entity, _, spot) = self.scenery.iter().find(|(_, at, _)| {
            let position = at.translation();
            position.distance_squared(origin) <= 0.1_f32.powi(2)
                && authority_point_in_reach(position, point, 4.0)
        })?;
        Some((entity, spot))
    }

    fn decoration_subject(&self, spot: &DecorationSpot, origin: Vec3) -> Option<PingSubject> {
        let kind = spot.kind.trim();
        if let Some(crop) = self.crop_in_bed(kind, origin) {
            return Some(PingSubject::Object(crop.to_string()));
        }
        let words = kind.rsplit('.').next()?.replace('_', " ");
        let mut chars = words.chars();
        let name = chars.next()?.to_uppercase().chain(chars).collect();
        Some(PingSubject::Object(name))
    }

    fn crop_in_bed(&self, kind: &str, origin: Vec3) -> Option<&str> {
        if !matches!(kind, "bot.grow_plot" | "bot.hydro_rack") {
            return None;
        }
        // Authored crop beds sit beside their worker's UtilitySpot on the same floor.
        let spots = self.spots.as_deref()?;
        let (plot, _) = self
            .botany
            .as_deref()?
            .plots
            .iter()
            .filter_map(|plot| {
                let at = spots.get(&plot.id)?.at;
                let distance = at.distance_squared(origin);
                (distance <= 2.05_f32.powi(2)).then_some((plot, distance))
            })
            .min_by(|(_, left), (_, right)| left.total_cmp(right))?;
        if !matches!(plot.state, BotanyPlotState::Growing | BotanyPlotState::Ripe) {
            return None;
        }
        self.catalog
            .as_deref()?
            .iter()
            .find(|crop| crop.id == plot.crop)
            .map(|crop| crop.name.as_str())
    }
}

fn manage_pings(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<PingRequested>>,
    pings: Query<(Entity, &WorldPing, &PlacedPing)>,
    players: ActivePlayers,
    targets: PingTargets,
    walls: Query<(&Transform, &Solid), Or<(With<AcousticOccluder>, With<crate::door::Door>)>>,
    time: Res<Time>,
    (lobby_colors, guest_colors): (Option<Res<SessionPingColors>>, Query<&PingColor>),
    (mut last, mut active): (
        Local<HashMap<Entity, f64>>,
        Local<Vec<(Entity, Entity, PlacedPing)>>,
    ),
) {
    let now = time.elapsed_secs_f64();
    last.retain(|_, previous| now - *previous < PING_INTERVAL);
    // Count queued spawns and removals too when several inputs arrive in one update.
    active.clear();
    for (marker, ping, placed) in &pings {
        let anchor_exists = match placed.anchor {
            PingAnchor::Object(object) => targets.objects.contains(object),
            PingAnchor::Decoration(decoration) => targets.scenery.contains(decoration),
            PingAnchor::Point(_) => true,
        };
        if placed.expires <= now || !players.chemists.contains(ping.sender) || !anchor_exists {
            commands.entity(marker).despawn();
        } else {
            active.push((marker, ping.sender, *placed));
        }
    }

    for request in requests.read() {
        let Some(sender) = players.actor(request.client_id) else {
            continue;
        };
        let Ok(actor) = players.positions.get(sender) else {
            continue;
        };
        let eye = actor.translation + Vec3::Y * crate::player::EYE_HEIGHT;
        if !authority_point_in_reach(eye, request.point, PING_REACH + 0.3)
            || !clear_line(eye, request.point, &walls)
        {
            continue;
        }
        let object = request.target.and_then(|target| {
            let object = targets.objects.get(target).ok()?;
            (object.contains_hit(request.point) || targets.on_blob_trace(&object, request.point))
                .then_some((target, object))
        });
        let decoration = if object.is_none() {
            request.decoration.and_then(|origin| {
                let (entity, spot) = targets.decoration_at(origin, request.point)?;
                Some((entity, spot, origin))
            })
        } else {
            None
        };
        let anchor = if let Some((target, _)) = object.as_ref() {
            PingAnchor::Object(*target)
        } else if let Some((entity, ..)) = decoration {
            PingAnchor::Decoration(entity)
        } else {
            PingAnchor::Point(request.point)
        };

        if let Some(index) = active
            .iter()
            .position(|(_, owner, placed)| *owner == sender && placed.anchor.matches(anchor))
        {
            let (marker, _, _) = active.swap_remove(index);
            commands.entity(marker).despawn();
            continue;
        }
        if last.contains_key(&sender) {
            continue;
        }
        let own = active
            .iter()
            .enumerate()
            .filter(|(_, (_, owner, _))| *owner == sender);
        if own.clone().count() >= MAX_PINGS_PER_PLAYER {
            if let Some((index, _)) =
                own.min_by(|(_, (_, _, a)), (_, (_, _, b))| a.expires.total_cmp(&b.expires))
            {
                let (marker, _, _) = active.swap_remove(index);
                commands.entity(marker).despawn();
            }
        }

        let subject = object
            .as_ref()
            .and_then(|(_, object)| object.subject(targets.catalog.as_deref()))
            .or_else(|| {
                let (_, spot, origin) = decoration?;
                targets.decoration_subject(spot, origin)
            });
        last.insert(sender, now);
        let color = match request.client_id {
            ClientId::Server => lobby_colors
                .as_deref()
                .map_or(PingColor::Red, |colors| colors.host),
            ClientId::Client(client) => guest_colors.get(client).copied().unwrap_or_default(),
        };
        let placed = PlacedPing {
            anchor,
            expires: now + PING_LIFETIME,
        };
        let marker = commands
            .spawn((
                WorldPing {
                    sender,
                    target: object.as_ref().map(|(target, _)| *target),
                    point: request.point,
                    offset: object.map_or(Vec3::ZERO, |(_, object)| {
                        request.point - object.at.translation()
                    }),
                    subject,
                    color,
                },
                placed,
                Replicated,
                crate::until_we_leave_the_lab(),
            ))
            .id();
        active.push((marker, sender, placed));
    }
}

pub(crate) fn can_handoff(kind: ContainerKind) -> bool {
    matches!(kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
}

type BatchVessels<'w, 's> = Query<
    'w,
    's,
    (
        &'static Container,
        Option<&'static InventorySlot>,
        Option<&'static InSlot>,
        Option<&'static InSlotB>,
        Option<&'static InSlotC>,
    ),
>;

fn assign_handoffs(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<BatchHandoffRequested>>,
    mut feedback: MessageWriter<ToClients<HandoffFeedback>>,
    players: ActivePlayers,
    vessels: BatchVessels,
    machines: Query<&Machine>,
    assigned: Query<(Entity, &AnalyzerHandoff)>,
) {
    let mut reserved_recipients = bevy::platform::collections::HashSet::new();
    let mut reserved_items = bevy::platform::collections::HashSet::new();
    for request in requests.read() {
        let Some(sender) = players.actor(request.client_id) else {
            continue;
        };
        let (recipient, item) = (request.recipient, request.item);
        let accessible = vessels.get(item).is_ok_and(|(beaker, held, a, b, c)| {
            can_handoff(beaker.kind)
                && (held.is_some_and(|slot| slot.owner == sender)
                    || slotted_machine((a, b, c))
                        .and_then(|station| machines.get(station).ok())
                        .is_some_and(|machine| machine.access.visit(sender).is_some()))
        });
        let message = if !accessible || sender == recipient || !players.chemists.contains(recipient)
        {
            HandoffFeedback::Unavailable
        } else if assigned.contains(recipient)
            || assigned.iter().any(|(_, task)| task.item == item)
            || reserved_recipients.contains(&recipient)
            || reserved_items.contains(&item)
        {
            HandoffFeedback::Busy
        } else {
            reserved_recipients.insert(recipient);
            reserved_items.insert(item);
            commands
                .entity(recipient)
                .insert(AnalyzerHandoff { item, sender });
            HandoffFeedback::Sent
        };
        feedback.write(ToClients {
            targets: SendTargets::Single(request.client_id),
            message,
        });
    }
}

fn maintain_handoffs(
    mut commands: Commands,
    mut dismissals: MessageReader<FromClient<DismissBatchHandoff>>,
    chemists: Query<(Entity, &Chemist)>,
    assignments: Query<(Entity, &AnalyzerHandoff)>,
    vessels: Query<(), With<Container>>,
    scans: Query<&AnalyzerSnapshot, Changed<AnalyzerSnapshot>>,
) {
    let dismiss: bevy::platform::collections::HashSet<_> = dismissals
        .read()
        .filter_map(|request| Some((chemist_entity(&chemists, request.client_id)?, request.item)))
        .collect();
    for (recipient, task) in &assignments {
        if !chemists.contains(recipient)
            || !vessels.contains(task.item)
            || dismiss.contains(&(recipient, task.item))
            || scans.iter().any(|scan| scan.item == task.item)
        {
            commands.entity(recipient).remove::<AnalyzerHandoff>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::CarrySlot;
    use std::time::Duration;

    fn chemist(app: &mut App) -> (ClientId, Entity) {
        let client = ClientId::Client(app.world_mut().spawn_empty().id());
        let actor = app
            .world_mut()
            .spawn((Chemist { client }, Transform::default()))
            .id();
        (client, actor)
    }

    fn ping_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<FromClient<PingRequested>>()
            .add_systems(Update, manage_pings);
        app
    }

    fn send_ping(
        app: &mut App,
        client_id: ClientId,
        point: Vec3,
        target: Option<Entity>,
        decoration: Option<Vec3>,
    ) {
        app.world_mut().write_message(FromClient {
            client_id,
            message: PingRequested {
                point,
                target,
                decoration,
            },
        });
        app.update();
    }

    fn active_pings(app: &mut App) -> Vec<WorldPing> {
        let world = app.world_mut();
        world.query::<&WorldPing>().iter(world).cloned().collect()
    }

    #[test]
    fn world_pings_use_a_real_target_when_possible_and_respect_walls() {
        let mut app = ping_app();
        let (client_id, actor) = chemist(&mut app);
        let point = Vec3::new(0.0, crate::player::EYE_HEIGHT, -8.0);
        let target = app
            .world_mut()
            .spawn((Replicated, GlobalTransform::from_translation(point)))
            .id();
        let wall = app
            .world_mut()
            .spawn((
                Transform::from_translation(Vec3::new(0.0, 1.5, -4.0)),
                AcousticOccluder,
                Solid {
                    half_extents: Vec3::new(1.0, 1.5, 0.25),
                },
            ))
            .id();
        let ping = |app: &mut App, point| {
            send_ping(app, client_id, point, Some(target), None);
            active_pings(app)
        };
        assert!(ping(&mut app, point).is_empty());
        app.world_mut().entity_mut(wall).despawn();
        assert!(ping(&mut app, Vec3::NAN).is_empty());
        let pings = ping(&mut app, point);
        assert_eq!(pings.len(), 1);
        assert_eq!((pings[0].sender, pings[0].target), (actor, Some(target)));
        let another_point = point + Vec3::X * 4.0;
        assert_eq!(
            ping(&mut app, another_point).len(),
            1,
            "new pings are rate limited"
        );
        assert!(ping(&mut app, point + Vec3::X * 0.2).is_empty());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(1));
        let pings = ping(&mut app, another_point);
        assert_eq!(pings.len(), 1);
        assert_eq!(pings[0].target, None);
    }

    #[test]
    fn each_player_keeps_their_five_newest_pings_and_each_expires_after_seven_seconds() {
        let mut app = ping_app();
        let (client, actor) = chemist(&mut app);
        let (teammate, other) = chemist(&mut app);
        let point = Vec3::new(-2.0, 0.0, -8.0);
        let advance = |app: &mut App, seconds| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs(seconds));
            app.update();
        };
        send_ping(&mut app, teammate, point, None, None);
        for index in 0..6 {
            advance(&mut app, 1);
            send_ping(&mut app, client, point + Vec3::X * index as f32, None, None);
        }
        let pings = active_pings(&mut app);
        assert_eq!(pings.iter().filter(|p| p.sender == actor).count(), 5);
        assert!(pings.iter().any(|p| p.point == point && p.sender == other));
        assert!(pings.iter().all(|p| p.point != point || p.sender != actor));
        assert!(pings.iter().any(|p| p.point == point + Vec3::X * 5.0));

        advance(&mut app, 1);
        assert_eq!(active_pings(&mut app).len(), 5);
        advance(&mut app, 2);
        assert_eq!(active_pings(&mut app).len(), 4);
        advance(&mut app, 4);
        assert!(active_pings(&mut app).is_empty());
    }

    #[test]
    fn repeating_a_ping_clears_only_the_players_own_ground_or_decoration_ping() {
        let mut app = ping_app();
        let (client, _) = chemist(&mut app);
        let (teammate, other) = chemist(&mut app);
        let point = Vec3::new(-2.0, 0.0, -8.0);
        send_ping(&mut app, client, point, None, None);
        send_ping(&mut app, teammate, point, None, None);
        send_ping(&mut app, client, point + Vec3::Z * 0.35, None, None);
        let pings = active_pings(&mut app);
        assert_eq!(pings.len(), 1);
        assert_eq!(pings[0].sender, other);

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(1));
        let at = Vec3::new(2.0, 0.0, -6.0);
        app.world_mut().spawn((
            DecorationSpot {
                kind: "bot.planter_row".into(),
            },
            WorldAssetRoot(default()),
            GlobalTransform::from_translation(at),
        ));
        send_ping(&mut app, client, at + Vec3::Y, None, Some(at));
        assert_eq!(active_pings(&mut app).len(), 2);
        send_ping(&mut app, client, at + Vec3::Y + Vec3::X, None, Some(at));
        let pings = active_pings(&mut app);
        assert_eq!(pings.len(), 1);
        assert_eq!(pings[0].sender, other);
    }

    #[test]
    fn world_pings_name_public_objects_and_the_crop_in_a_map_bed() {
        use crate::blob::{BlobVisualStage, SiteMount, SiteRole};
        use crate::produce::{CropQuality, ProduceId};

        let mut app = crate::machines::tests::test_app();
        let bed = Vec3::new(3.0, 0.0, -4.0);
        let mut spots = UtilitySpots::default();
        spots.insert("botany.bed.1", bed + Vec3::Z * 2.0, 1);
        app.insert_resource(spots)
            .init_resource::<BotanyWorkState>()
            .init_resource::<Time>()
            .add_message::<FromClient<PingRequested>>()
            .add_systems(Update, manage_pings);
        let (client_id, _) = chemist(&mut app);
        let point = Vec3::new(0.0, 0.95, -4.0);
        let at = GlobalTransform::from_translation(point);
        let npc = app
            .world_mut()
            .spawn((
                Replicated,
                at,
                CrewMember {
                    name: "Botanist Ivy".into(),
                    role: "Botany".into(),
                },
                Interactable::new("Talk"),
            ))
            .id();
        let beaker = app
            .world_mut()
            .spawn((
                Replicated,
                at,
                Container::new(ContainerKind::Beaker),
                Label("Next batch".into()),
            ))
            .id();
        let aloe = app
            .world_mut()
            .spawn((Replicated, at, Produce(ProduceId(1), CropQuality::Good)))
            .id();
        let locker = app
            .world_mut()
            .spawn((Replicated, at, Interactable::new("Restricted assay locker")))
            .id();
        let core = BlobSite {
            campaign: 1,
            index: 0,
            parent: None,
            role: SiteRole::Core,
            mount: SiteMount::Floor,
            stage: BlobVisualStage::Active,
            rupture: 0,
            warning: false,
            spread: 0,
            grown: 20,
            burn: 0,
            phase: 0,
            seared: 0,
        };
        let blob = app.world_mut().spawn((Replicated, at, core)).id();
        let branch = app
            .world_mut()
            .spawn((
                Replicated,
                GlobalTransform::from_translation(point - Vec3::Z * 10.0),
                BlobSite {
                    index: 1,
                    parent: Some(0),
                    role: SiteRole::Joint,
                    ..core
                },
            ))
            .id();
        app.world_mut().spawn((
            DecorationSpot {
                kind: "bot.grow_plot".into(),
            },
            WorldAssetRoot(default()),
            GlobalTransform::from_translation(bed),
        ));
        let ping = |app: &mut App, target, point, decoration| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs(1));
            send_ping(app, client_id, point, target, decoration);
            let world = app.world_mut();
            world
                .query::<(&WorldPing, &PlacedPing)>()
                .iter(world)
                .max_by(|(_, a), (_, b)| a.expires.total_cmp(&b.expires))
                .unwrap()
                .0
                .subject
                .clone()
                .unwrap()
        };
        assert_eq!(
            ping(&mut app, Some(npc), point, None),
            PingSubject::Npc("Botanist Ivy".into())
        );
        assert_eq!(
            ping(&mut app, Some(beaker), point, None).name(),
            "Next batch"
        );
        assert_eq!(ping(&mut app, Some(aloe), point, None).name(), "Aloe");
        assert_eq!(
            ping(&mut app, Some(locker), point, None).name(),
            "Restricted assay locker"
        );
        assert!(ping(&mut app, Some(blob), point, None)
            .name()
            .starts_with("Blob · "));
        assert!(ping(&mut app, Some(branch), point - Vec3::Z * 5.0, None)
            .name()
            .starts_with("Blob · "));
        assert_eq!(
            ping(&mut app, None, bed + Vec3::Y, Some(bed)).name(),
            "Ambrosia Vulgaris"
        );
    }

    #[test]
    fn analyzer_handoff_tracks_one_vessel_until_it_is_scanned() {
        let mut app = crate::machines::tests::test_app();
        app.add_message::<FromClient<BatchHandoffRequested>>()
            .add_message::<FromClient<DismissBatchHandoff>>()
            .add_message::<ToClients<HandoffFeedback>>()
            .add_systems(Update, (maintain_handoffs, assign_handoffs).chain());
        let (sender_client, sender) = chemist(&mut app);
        let (other_client, recipient) = chemist(&mut app);
        let (_, other) = chemist(&mut app);
        let from = CarrySlot::Pack(0);
        let item = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Beaker),
                InventorySlot {
                    owner: sender,
                    slot: from,
                },
            ))
            .id();
        let send = |app: &mut App, client_id, recipient| {
            app.world_mut().write_message(FromClient {
                client_id,
                message: BatchHandoffRequested { item, recipient },
            });
            app.update();
            app.world_mut()
                .resource_mut::<Messages<ToClients<HandoffFeedback>>>()
                .drain()
                .last()
                .unwrap()
                .message
        };
        assert_eq!(
            send(&mut app, other_client, other),
            HandoffFeedback::Unavailable
        );
        assert_eq!(
            send(&mut app, sender_client, recipient),
            HandoffFeedback::Sent
        );
        assert_eq!(send(&mut app, sender_client, other), HandoffFeedback::Busy);
        assert_eq!(
            app.world().get::<InventorySlot>(item).unwrap().owner,
            sender
        );

        app.world_mut().entity_mut(item).insert(InventorySlot {
            owner: recipient,
            slot: from,
        });
        app.update();
        assert_eq!(
            app.world().get::<AnalyzerHandoff>(recipient).unwrap().item,
            item
        );
        let report = crate::analysis_reports::AnalysisReport::measure(
            &app.world().get::<Container>(item).unwrap().solution,
            app.world().resource::<crate::chem_data::ChemDb>(),
            7,
            2.0,
            None,
        );
        app.world_mut().spawn(AnalyzerSnapshot { item, report });
        app.update();
        assert!(app.world().get::<AnalyzerHandoff>(recipient).is_none());
    }

    #[test]
    fn a_guests_ping_and_incoming_handoff_map_to_the_same_beaker() {
        use crate::containers::CarrySlot;
        use crate::net::AccountId;
        use crate::player::PlayerAccount;
        use bevy::state::app::StatesPlugin;
        use bevy_replicon::test_app::ServerTestAppExt;

        let mut server = App::new();
        let mut guest = App::new();
        server.insert_resource(crate::net::LaunchMode::Host);
        guest.insert_resource(crate::net::LaunchMode::Join(
            "127.0.0.1:5327".parse().unwrap(),
        ));
        for peer in [&mut server, &mut guest] {
            peer.add_plugins((
                MinimalPlugins,
                StatesPlugin,
                RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
            ))
            .insert_state(AppState::Playing)
            .add_plugins(CoopSignalsPlugin)
            .replicate::<PlayerAccount>()
            .replicate::<Container>();
            peer.finish();
        }
        server.connect_client(&mut guest);
        let link = server
            .world_mut()
            .query_filtered::<Entity, With<ConnectedClient>>()
            .single(server.world())
            .unwrap();
        server.world_mut().entity_mut(link).insert(PingColor::Blue);
        let owner_account = AccountId::from_bytes([1; 16]);
        let guest_account = AccountId::from_bytes([2; 16]);
        let owner = server
            .world_mut()
            .spawn((
                Replicated,
                PlayerAccount(owner_account),
                Chemist {
                    client: ClientId::Server,
                },
                Transform::default(),
            ))
            .id();
        let actor = server
            .world_mut()
            .spawn((
                Replicated,
                PlayerAccount(guest_account),
                Chemist {
                    client: ClientId::Client(link),
                },
                Transform::default(),
            ))
            .id();
        let point = Vec3::new(0.0, crate::player::EYE_HEIGHT, -3.0);
        let beaker = server
            .world_mut()
            .spawn((
                Replicated,
                Container::new(ContainerKind::Beaker),
                Label("Next batch".into()),
                GlobalTransform::from_translation(point),
                InventorySlot {
                    owner,
                    slot: CarrySlot::Pack(0),
                },
            ))
            .id();
        let settle = |server: &mut App, guest: &mut App| {
            for _ in 0..5 {
                server.update();
                server.exchange_with_client(guest);
                guest.update();
            }
        };
        settle(&mut server, &mut guest);
        let guest_actor = guest
            .world_mut()
            .query::<(Entity, &PlayerAccount)>()
            .iter(guest.world())
            .find_map(|(actor, account)| (account.0 == guest_account).then_some(actor))
            .unwrap();
        let guest_beaker = guest
            .world_mut()
            .query_filtered::<Entity, With<Container>>()
            .single(guest.world())
            .unwrap();
        guest
            .world_mut()
            .entity_mut(guest_actor)
            .insert(LocalPlayer);
        guest.world_mut().write_message(PingRequested {
            point,
            target: Some(guest_beaker),
            decoration: None,
        });
        server.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: PingRequested {
                point,
                target: Some(beaker),
                decoration: None,
            },
        });
        server.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: BatchHandoffRequested {
                item: beaker,
                recipient: actor,
            },
        });
        settle(&mut server, &mut guest);
        let pings = active_pings(&mut guest);
        assert_eq!(pings.len(), 2);
        assert!(pings
            .iter()
            .any(|ping| ping.sender == guest_actor && ping.color == PingColor::Blue));
        assert!(pings
            .iter()
            .any(|ping| ping.sender != guest_actor && ping.color == PingColor::Red));
        assert!(pings.iter().all(|ping| {
            ping.target == Some(guest_beaker)
                && ping
                    .subject
                    .as_ref()
                    .is_some_and(|subject| subject.name() == "Next batch")
        }));
        let received = guest.world().get::<AnalyzerHandoff>(guest_actor).unwrap();
        assert_eq!(received.item, guest_beaker);
        assert_eq!(
            guest
                .world()
                .get::<PlayerAccount>(received.sender)
                .unwrap()
                .0,
            owner_account
        );

        guest.world_mut().write_message(PingRequested {
            point: point + Vec3::X * 0.2,
            target: Some(guest_beaker),
            decoration: None,
        });
        settle(&mut server, &mut guest);
        let pings = active_pings(&mut guest);
        assert_eq!(pings.len(), 1);
        assert_eq!(
            guest
                .world()
                .get::<PlayerAccount>(pings[0].sender)
                .unwrap()
                .0,
            owner_account
        );
        assert_eq!(active_pings(&mut server)[0].sender, owner);
    }
}
