//! Small team callouts projected over the lab and the controls for sending a batch.
use super::*;
use crate::coop_signals::{
    npc_ping_anchor, ping_in_view_range, AnalyzerHandoff, ContainerMove, ContainerMoved,
    HandoffFeedback, WorldPing,
};
use crate::player::{display_name, PlayerAccount, PlayerCamera};
use bevy::math::Rot2;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct BatchPanel {
    pub item: Option<Entity>,
    pub picker: Option<Entity>,
    pub teammates: Vec<(Entity, String)>,
    pub received: Option<AnalyzerHandoff>,
    pub result: Option<HandoffFeedback>,
}

impl BatchPanel {
    pub(super) fn draw(&self, parent: &mut ChildSpawnerCommands) {
        if (self.item.is_none() || self.teammates.is_empty())
            && self.received.is_none()
            && self.result.is_none()
        {
            return;
        }
        parent.spawn(wrap_row()).with_children(|row| {
            if let Some(item) = self.item.filter(|_| !self.teammates.is_empty()) {
                if self.picker == Some(item) {
                    row.spawn(label(
                        "Choose a teammate for the Analyzer",
                        13.0,
                        TEXT_SECONDARY,
                    ));
                    for (player, name) in &self.teammates {
                        row.spawn(styled_button(
                            name.clone(),
                            PanelAction::SendAnalyzerBatch(item, *player),
                            ButtonTone::Choice,
                        ));
                    }
                    row.spawn(styled_button(
                        "Cancel",
                        PanelAction::BatchPicker(item),
                        ButtonTone::Utility,
                    ));
                } else {
                    row.spawn(styled_button(
                        "Send beaker to Analyzer",
                        PanelAction::BatchPicker(item),
                        ButtonTone::Utility,
                    ));
                }
            }
            if let Some(received) = self.received {
                row.spawn(label("Assigned batch · Analyzer", 13.0, GOOD_TEXT));
                row.spawn(styled_button(
                    "Dismiss",
                    PanelAction::DismissAnalyzerBatch(received.item),
                    ButtonTone::Utility,
                ));
            }
            if let Some(result) = self.result {
                let (title, detail) = handoff_result(result);
                row.spawn(label(format!("{title} · {detail}"), 13.0, TEXT_SECONDARY));
            }
        });
    }
}

pub(super) fn container_move_text(
    notice: ContainerMoved,
    local: Entity,
    accounts: &Query<&PlayerAccount>,
) -> String {
    let name = if notice.actor == local {
        "You".to_string()
    } else {
        chemist_name(notice.actor, accounts)
    };
    let kind = notice.kind.label().to_lowercase();
    let action = match notice.action {
        ContainerMove::Loaded => "loaded",
        ContainerMove::Swapped => "swapped in",
        ContainerMove::Staged => "staged",
        ContainerMove::Took => "took",
        ContainerMove::Advanced => return format!("{name} moved the {kind} into the active slot"),
    };
    format!("{name} {action} the {kind}")
}

fn chemist_name(player: Entity, accounts: &Query<&PlayerAccount>) -> String {
    accounts
        .get(player)
        .map_or_else(|_| "Chemist".to_string(), |account| display_name(account.0))
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(super) enum Marker {
    Ping(Entity),
    Batch,
}

struct Callout {
    marker: Marker,
    position: Vec2,
    caption: Option<String>,
    color: Color,
}

#[derive(SystemParam)]
pub(super) struct MarkerTargets<'w, 's> {
    actors: Query<'w, 's, &'static GlobalTransform>,
    inventory: Query<'w, 's, &'static InventorySlot>,
    machines: Query<'w, 's, (&'static Machine, &'static GlobalTransform)>,
    accounts: Query<'w, 's, &'static PlayerAccount>,
    blood: Query<'w, 's, &'static crate::body::Bloodstream>,
}

impl MarkerTargets<'_, '_> {
    fn item_position(&self, item: Entity) -> Option<Vec3> {
        if let Ok(slot) = self.inventory.get(item) {
            return self
                .actors
                .get(slot.owner)
                .ok()
                .map(|at| at.translation() + Vec3::Y * 1.5);
        }
        self.actors.get(item).ok().map(GlobalTransform::translation)
    }

    fn npc_head(&self, npc: Entity) -> Option<Vec3> {
        let root = self.actors.get(npc).ok()?.translation();
        Some(npc_ping_anchor(root, self.blood.get(npc).ok()))
    }
}

pub(super) fn update_markers(
    mut commands: Commands,
    local: Query<(Entity, &InteractionMode, Option<&AnalyzerHandoff>), With<LocalPlayer>>,
    cameras: Query<(&Camera, &GlobalTransform, &PlayerCamera)>,
    pings: Query<(Entity, &WorldPing)>,
    paused: Option<Res<crate::settings::Paused>>,
    scale: Res<UiScale>,
    targets: MarkerTargets,
    mut nodes: Query<(Entity, &Marker, &mut Node, Option<&Children>)>,
    mut text: Query<&mut Text>,
) {
    let mut callouts = Vec::new();
    if let Some((actor, mode, batch)) = local.iter().next() {
        if mode.is_roaming() && !paused.is_some_and(|paused| paused.0) {
            if let Some((camera, view, _)) =
                cameras.iter().find(|(_, _, view)| view.chemist == actor)
            {
                let mut mark = |marker, at, caption: Option<String>, color| {
                    if let Some(position) =
                        reference::waypoint::pin_position(camera, view, at, scale.0)
                    {
                        callouts.push(Callout {
                            marker,
                            position,
                            caption: caption.map(font_safe_text),
                            color,
                        });
                    }
                };
                for (marker, ping) in &pings {
                    let anchor = if let Some(target) = ping.target {
                        let at = if ping.npc().is_some() {
                            targets.npc_head(target)
                        } else {
                            targets.item_position(target).map(|at| at + ping.offset)
                        };
                        let Some(at) = at else { continue };
                        at
                    } else {
                        ping.point
                    };
                    if !ping_in_view_range(view.translation(), anchor) {
                        continue;
                    }
                    let caption = ping
                        .subject
                        .as_ref()
                        .map(|subject| subject.name().to_string());
                    mark(Marker::Ping(marker), anchor, caption, ping.color.tint());
                }
                if let Some(batch) = batch {
                    let carrying = targets
                        .inventory
                        .get(batch.item)
                        .is_ok_and(|slot| slot.owner == actor);
                    let to_analyzer = carrying
                        .then(|| {
                            targets
                                .machines
                                .iter()
                                .filter(|(machine, _)| machine.kind == MachineKind::Analyzer)
                                .min_by(|(a, left), (b, right)| {
                                    (!a.available_to(actor))
                                        .cmp(&!b.available_to(actor))
                                        .then_with(|| {
                                            left.translation()
                                                .distance_squared(view.translation())
                                                .total_cmp(
                                                    &right
                                                        .translation()
                                                        .distance_squared(view.translation()),
                                                )
                                        })
                                })
                                .map(|(_, station)| station.translation() + Vec3::Y * 1.0)
                        })
                        .flatten();
                    if let Some(at) = to_analyzer {
                        mark(
                            Marker::Batch,
                            at,
                            Some("Analyze the beaker".to_string()),
                            GOOD_TEXT,
                        );
                    } else if let Some(at) = targets.item_position(batch.item) {
                        mark(
                            Marker::Batch,
                            at + Vec3::Y * 0.24,
                            Some(format!(
                                "{} · Take beaker to Analyzer",
                                chemist_name(batch.sender, &targets.accounts)
                            )),
                            GOOD_TEXT,
                        );
                    }
                }
            }
        }
    }

    for (entity, marker, mut node, children) in &mut nodes {
        let Some(index) = callouts
            .iter()
            .position(|callout| callout.marker == *marker)
        else {
            commands.entity(entity).despawn();
            continue;
        };
        let callout = callouts.swap_remove(index);
        place_marker(&mut node, &callout);
        if let Some((child, caption)) = children
            .and_then(|children| children.iter().next())
            .zip(callout.caption)
        {
            if let Ok(mut label) = text.get_mut(child) {
                if label.0 != caption {
                    label.0 = caption;
                }
            }
        }
    }
    for callout in callouts {
        let (mut node, transform, background, border, font_size) =
            match (callout.marker, &callout.caption) {
                (Marker::Ping(_), None) => (
                    Node {
                        width: px(10),
                        height: px(10),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    UiTransform::from_rotation(Rot2::degrees(45.0)),
                    callout.color,
                    PANEL_BG,
                    11.0,
                ),
                (Marker::Ping(_), Some(_)) => (
                    Node {
                        max_width: px(132),
                        padding: UiRect::axes(px(5), px(2)),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    },
                    UiTransform::from_translation(Val2::percent(-50.0, -100.0)),
                    PANEL_BG,
                    callout.color,
                    11.0,
                ),
                (Marker::Batch, _) => (
                    Node {
                        width: px(168),
                        min_height: px(25),
                        padding: UiRect::axes(px(6), px(3)),
                        border_radius: BorderRadius::all(px(6)),
                        ..default()
                    },
                    UiTransform::IDENTITY,
                    PANEL_BG,
                    callout.color,
                    13.0,
                ),
            };
        node.position_type = PositionType::Absolute;
        node.border = UiRect::all(px(1));
        node.align_items = AlignItems::Center;
        node.justify_content = JustifyContent::Center;
        place_marker(&mut node, &callout);
        let mut marker = commands.spawn((
            callout.marker,
            node,
            transform,
            BackgroundColor(background),
            BorderColor::all(border),
            GlobalZIndex(8),
            projected::AvoidProjected,
            Pickable::IGNORE,
            crate::until_we_leave_the_lab(),
        ));
        if let Some(caption) = callout.caption {
            marker.with_child((
                label(caption, font_size, callout.color),
                TextLayout::justify(Justify::Center),
                Pickable::IGNORE,
            ));
        }
    }
}

fn place_marker(node: &mut Node, callout: &Callout) {
    let at = callout.position;
    let (left, top) = match (callout.marker, &callout.caption) {
        (Marker::Ping(_), None) => (px(at.x - 5.0), px(at.y - 5.0)),
        (Marker::Ping(_), Some(_)) => (px(at.x), px(at.y - 6.0)),
        (Marker::Batch, _) => (px(at.x - 84.0), px((at.y - 29.0).max(4.0))),
    };
    if (node.left, node.top) != (left, top) {
        node.left = left;
        node.top = top;
    }
}

pub(super) fn announce_handoff(
    mut feedback: MessageReader<HandoffFeedback>,
    mut toasts: MessageWriter<toasts::ShowToast>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
) {
    for message in feedback.read() {
        if !modes.iter().any(InteractionMode::is_roaming) {
            continue;
        }
        let (title, subtitle) = handoff_result(*message);
        toasts.write(toasts::ShowToast {
            kicker: "CO-OP",
            title: title.into(),
            subtitle: subtitle.into(),
            background: PANEL_BG,
        });
    }
}

fn handoff_result(message: HandoffFeedback) -> (&'static str, &'static str) {
    match message {
        HandoffFeedback::Sent => (
            "Batch sent",
            "Set it down or leave it in the machine for pickup.",
        ),
        HandoffFeedback::Busy => (
            "Batch already assigned",
            "The beaker or teammate already has an active handoff.",
        ),
        HandoffFeedback::Unavailable => (
            "Batch unavailable",
            "Check that the beaker and teammate are still available.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coop_signals::PingSubject;
    use crate::net::lobby::PingColor;
    use bevy::camera::{ComputedCameraValues, RenderTargetInfo};

    fn camera() -> Camera {
        Camera {
            computed: ComputedCameraValues {
                clip_from_view: Mat4::perspective_infinite_reverse_rh(1.0, 4.0 / 3.0, 0.1),
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::new(800, 600),
                    ..default()
                }),
                ..default()
            },
            ..default()
        }
    }

    #[test]
    fn an_npc_ping_bubble_follows_the_character_and_disappears_with_it() {
        let mut app = App::new();
        app.insert_resource(UiScale(1.0))
            .add_systems(Update, update_markers);
        let actor = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let point = Vec3::new(-2.0, 0.93, -6.0);
        let npc = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(point))
            .id();
        let camera_entity = app
            .world_mut()
            .spawn((
                camera(),
                GlobalTransform::IDENTITY,
                PlayerCamera { chemist: actor },
            ))
            .id();
        app.world_mut().spawn(WorldPing {
            sender: actor,
            target: Some(npc),
            point,
            offset: Vec3::ZERO,
            subject: Some(PingSubject::Npc("Botanist Ivy".into())),
            color: PingColor::Blue,
        });
        app.update();
        let mut bubbles = app
            .world_mut()
            .query_filtered::<(&Node, &BorderColor, &BackgroundColor, Option<&Children>), With<Marker>>();
        let (node, border, _, children) = bubbles.single(app.world()).unwrap();
        let first = node.left;
        assert_eq!(*border, BorderColor::all(PingColor::Blue.tint()));
        let children = children.unwrap();
        assert_eq!(children.len(), 1, "the bubble has only the subject label");
        let text = app.world().get::<Text>(children[0]).unwrap();
        assert_eq!(text.0, "Botanist Ivy");
        app.world_mut()
            .entity_mut(npc)
            .insert(GlobalTransform::from_translation(point + Vec3::X * 4.0));
        app.update();
        let (node, _, _, _) = bubbles.single(app.world()).unwrap();
        assert_ne!(node.left, first);
        let ground = app
            .world_mut()
            .spawn(WorldPing {
                sender: actor,
                target: None,
                point: point + Vec3::X * 3.0,
                offset: Vec3::ZERO,
                subject: None,
                color: PingColor::Red,
            })
            .id();
        app.update();
        assert_eq!(bubbles.iter(app.world()).count(), 2);
        let (dot, _, fill, _) = bubbles
            .iter(app.world())
            .find(|(_, _, _, children)| children.is_none())
            .unwrap();
        assert_eq!((dot.width, dot.height), (px(10), px(10)));
        assert_eq!(fill.0, PingColor::Red.tint());

        app.world_mut()
            .entity_mut(camera_entity)
            .insert(GlobalTransform::from_translation(Vec3::Z * 40.0));
        app.update();
        assert_eq!(bubbles.iter(app.world()).count(), 0);
        app.world_mut()
            .entity_mut(camera_entity)
            .insert(GlobalTransform::IDENTITY);
        app.update();
        assert_eq!(bubbles.iter(app.world()).count(), 2);
        app.world_mut().entity_mut(npc).despawn();
        app.update();
        assert_eq!(bubbles.iter(app.world()).count(), 1);
        app.world_mut().entity_mut(ground).despawn();
        app.update();
        assert_eq!(bubbles.iter(app.world()).count(), 0);
    }

    #[test]
    fn the_handoff_pin_follows_the_beaker_then_guides_its_carrier_to_analyzer() {
        let mut app = App::new();
        app.insert_resource(UiScale(1.0))
            .add_systems(Update, update_markers);
        let sender = app.world_mut().spawn_empty().id();
        let beaker = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(
                -2.0, 0.0, -6.0,
            )))
            .id();
        let actor = app
            .world_mut()
            .spawn((
                LocalPlayer,
                InteractionMode::Roaming,
                AnalyzerHandoff {
                    item: beaker,
                    sender,
                },
            ))
            .id();
        let view = GlobalTransform::IDENTITY;
        app.world_mut()
            .spawn((camera(), view, PlayerCamera { chemist: actor }));
        let analyzer = Vec3::new(2.0, 0.0, -6.0);
        app.world_mut().spawn((
            Machine::new(MachineKind::Analyzer),
            GlobalTransform::from_translation(analyzer),
        ));
        let left = |app: &mut App| {
            let node = app
                .world_mut()
                .query_filtered::<&Node, With<Marker>>()
                .single(app.world())
                .unwrap();
            let Val::Px(x) = node.left else {
                panic!("pin has no screen position");
            };
            x
        };
        app.update();
        let first = left(&mut app);
        app.world_mut()
            .entity_mut(beaker)
            .insert(GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -6.0)));
        app.update();
        let moved = left(&mut app);
        assert!(moved > first);
        app.world_mut().entity_mut(beaker).insert(InventorySlot {
            owner: actor,
            slot: CarrySlot::Pack(0),
        });
        app.update();
        assert!(left(&mut app) > moved);
        app.world_mut()
            .entity_mut(actor)
            .remove::<AnalyzerHandoff>();
        app.update();
        assert_eq!(
            app.world_mut().query::<&Marker>().iter(app.world()).count(),
            0
        );
    }
}
