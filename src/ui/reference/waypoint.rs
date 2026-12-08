//! The local guide's next piece of equipment, marked while walking in the lab.
use super::*;
use crate::lab::{DeliveryLane, DeliveryStations, MachineSpotId};
use crate::player::PlayerCamera;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Equipment(MachineKind),
    Spot(&'static str),
    Machine(Entity),
    Window(DeliveryLane),
    Item(Entity),
    Person(Entity),
}

impl Destination {
    fn matches(
        self,
        entity: Entity,
        kind: MachineKind,
        spot: Option<&MachineSpotId>,
        lane: DeliveryLane,
    ) -> bool {
        match self {
            Self::Equipment(wanted) => kind == wanted,
            Self::Spot(wanted) => spot.is_some_and(|id| id.0 == wanted),
            Self::Machine(wanted) => entity == wanted,
            Self::Window(wanted) => kind == MachineKind::DeliveryWindow && lane == wanted,
            Self::Item(_) | Self::Person(_) => false,
        }
    }
}

#[derive(Component)]
pub(in crate::ui) struct Waypoint;

pub(in crate::ui) fn spawn(mut commands: Commands) {
    commands.spawn((
        Waypoint,
        Node {
            display: Display::None,
            position_type: PositionType::Absolute,
            width: px(14),
            height: px(14),
            border: UiRect::all(px(2)),
            border_radius: BorderRadius::all(px(7)),
            ..default()
        },
        BackgroundColor(PANEL_BG),
        BorderColor::all(BOOK_ACCENT),
        GlobalZIndex(4),
        Pickable::IGNORE,
        crate::until_we_leave_the_lab(),
    ));
}

type Stations<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Machine,
        Option<&'static MachineSpotId>,
        Option<&'static DeliveryLane>,
        &'static GlobalTransform,
    ),
>;

/// Projects an item or station to the HUD. Team callouts stay at the edge
/// while a chemist is turning toward the target.
pub(in crate::ui) fn pin_position(
    camera: &Camera,
    view: &GlobalTransform,
    anchor: Vec3,
    scale: f32,
) -> Option<Vec2> {
    if !anchor.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let viewport = camera.logical_viewport_size()? / scale;
    let middle = viewport * 0.5;
    let edge = (middle - Vec2::new(88.0, 34.0)).max(Vec2::ONE);
    let direction = if let Ok(point) = camera.world_to_viewport(view, anchor) {
        point / scale - middle
    } else {
        let local = view.affine().inverse().transform_point3(anchor);
        let side = Vec2::new(local.x, -local.y);
        if side.length_squared() < 0.0001 {
            Vec2::Y * viewport.y
        } else {
            side.normalize() * viewport.length()
        }
    };
    let overshoot = (direction.abs() / edge).max_element().max(1.0);
    Some(middle + direction / overshoot)
}

pub(in crate::ui) fn update(
    guide: Res<guide::Readout>,
    players: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    paused: Option<Res<crate::settings::Paused>>,
    cameras: Query<(&Camera, &GlobalTransform), With<PlayerCamera>>,
    machines: Stations,
    objects: Query<&GlobalTransform>,
    stations: Option<Res<DeliveryStations>>,
    scale: Res<UiScale>,
    mut marker: Query<&mut Node, With<Waypoint>>,
) {
    let Ok(mut node) = marker.single_mut() else {
        return;
    };
    let spot = players
        .iter()
        .find(|(_, mode)| mode.is_roaming() && !paused.as_deref().is_some_and(|paused| paused.0))
        .zip(guide.instruction.as_ref().and_then(|step| step.destination))
        .zip(cameras.iter().next())
        .and_then(|(((player, _), destination), (camera, view))| {
            let viewport = camera.logical_viewport_size()?;
            let machine_anchor = || {
                machines
                    .iter()
                    .filter(|(entity, machine, spot, lane, at)| {
                        let lane = lane
                            .copied()
                            .or_else(|| stations.as_deref()?.lane_at(at.translation()));
                        destination.matches(*entity, machine.kind, *spot, lane.unwrap_or_default())
                    })
                    .min_by(|(a_entity, a, _, _, a_at), (b_entity, b, _, _, b_at)| {
                        (!a.available_to(player))
                            .cmp(&!b.available_to(player))
                            .then_with(|| {
                                a_at.translation()
                                    .distance_squared(view.translation())
                                    .total_cmp(
                                        &b_at.translation().distance_squared(view.translation()),
                                    )
                            })
                            .then_with(|| a_entity.cmp(b_entity))
                    })
                    .map(|(_, _, _, _, at)| at.translation() + Vec3::Y * 1.25)
            };
            let anchor = match destination {
                Destination::Item(item) => objects.get(item).ok()?.translation() + Vec3::Y * 0.35,
                Destination::Person(crew) => objects.get(crew).ok()?.translation() + Vec3::Y * 1.9,
                _ => machine_anchor()?,
            };
            let spot = camera.world_to_viewport(view, anchor).ok()?;
            let padding = Vec2::splat(12.0 * scale.0);
            (spot.cmpgt(padding).all() && spot.cmplt(viewport - padding).all()).then_some(spot)
        });
    if let Some(spot) = spot {
        node.left = px(spot.x / scale.0 - 7.0);
        node.top = px(spot.y / scale.0 - 7.0);
        node.display = Display::Flex;
    } else if node.display != Display::None {
        node.display = Display::None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::{ComputedCameraValues, RenderTargetInfo};

    #[test]
    fn walking_marker_moves_to_the_next_machine_and_hides_when_the_guide_stops() {
        let mut app = App::new();
        let scale = 1.5;
        app.insert_resource(UiScale(scale))
            .init_resource::<guide::Readout>()
            .add_systems(Startup, spawn)
            .add_systems(Update, update);
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let camera = Camera {
            computed: ComputedCameraValues {
                clip_from_view: Mat4::perspective_infinite_reverse_rh(1.0, 4.0 / 3.0, 0.1),
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::new(800, 600),
                    ..default()
                }),
                ..default()
            },
            ..default()
        };
        let view = GlobalTransform::IDENTITY;
        let expected_left = |at| {
            let point = camera
                .world_to_viewport(&view, at + Vec3::Y * 1.25)
                .unwrap();
            px(point.x / scale - 7.0)
        };
        let packager = Vec3::new(-1.0, 0.0, -5.0);
        let medical = Vec3::new(1.0, 0.0, -5.0);
        let left = expected_left(packager);
        let right = expected_left(medical);
        app.world_mut()
            .spawn((camera, PlayerCamera { chemist: player }, view));
        app.world_mut().spawn((
            Machine::new(MachineKind::Packager),
            GlobalTransform::from_translation(packager),
        ));
        for (lane, at) in [
            (DeliveryLane::Public, Vec3::new(0.0, 0.0, -4.0)),
            (DeliveryLane::Medical, medical),
        ] {
            app.world_mut().spawn((
                Machine::new(MachineKind::DeliveryWindow),
                lane,
                GlobalTransform::from_translation(at),
            ));
        }
        let show = |app: &mut App, destination: Option<Destination>, display, left| {
            app.world_mut().resource_mut::<guide::Readout>().instruction =
                destination.map(|destination| {
                    guide::Instruction::new(guide::Phase::Prepare, "Test step").toward(destination)
                });
            app.update();
            let world = app.world_mut();
            let node = world
                .query_filtered::<&Node, With<Waypoint>>()
                .single(world)
                .unwrap();
            assert_eq!(node.display, display);
            if display == Display::Flex {
                assert_eq!(node.left, left);
            }
        };
        show(
            &mut app,
            Some(Destination::Equipment(MachineKind::Packager)),
            Display::Flex,
            left,
        );
        let window = Destination::Window(DeliveryLane::Medical);
        show(&mut app, Some(window), Display::Flex, right);
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::ReadingBook(None));
        show(&mut app, Some(window), Display::None, right);
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Roaming);
        show(&mut app, None, Display::None, right);
    }
}
