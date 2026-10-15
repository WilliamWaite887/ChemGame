//! One current-task callout, anchored to the real object rather than a fixed bench.
use super::*;
use crate::containers::{InventorySlot, Stored};

#[derive(Component)]
struct Callout {
    content: String,
}
#[derive(Component)]
struct CalloutText;

/// The tutorial's one bubble look, in the world and on a machine panel alike.
pub(super) const ACCENT: Color = Color::srgb(0.4, 0.95, 0.8);

pub(super) fn bubble() -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            width: px(260),
            padding: UiRect::all(px(10)),
            border: UiRect::all(px(2)),
            border_radius: BorderRadius::all(px(8)),
            ..default()
        },
        BackgroundColor(crate::ui::PANEL_BG),
        BorderColor::all(ACCENT),
        glow(0.0),
        Visibility::Hidden,
        Pickable::IGNORE,
        bevy::ui::FocusPolicy::Pass,
    )
}

/// Its own node: layout measures text only on a node without children, and
/// a bubble has its pointer's parts as children.
pub(super) fn bubble_text() -> impl Bundle {
    (
        Node {
            width: percent(100),
            ..default()
        },
        Text::default(),
        TextFont::from_font_size(16.0),
        TextColor(crate::ui::TEXT),
        TextLayout::justify(Justify::Center),
        Pickable::IGNORE,
        // Without a policy a node blocks: a bubble would eat the very click
        // it is asking for whenever it sits over a control.
        bevy::ui::FocusPolicy::Pass,
    )
}

/// The border's glow, breathing slowly so the eye finds it.
pub(super) fn glow(seconds: f32) -> BoxShadow {
    BoxShadow(vec![ShadowStyle {
        color: ACCENT.with_alpha(0.35 + 0.25 * (seconds * 3.0).sin()),
        x_offset: px(0),
        y_offset: px(0),
        spread_radius: px(2),
        blur_radius: px(14),
    }])
}

#[derive(Resource, Default)]
pub(super) struct GuidanceState {
    pub feedback: String,
    route: Option<(Vec3, Vec3, u32, Option<Vec<Vec3>>)>,
}

fn waypoint(world: &mut World, from: Vec3, target: Vec3) -> Option<Vec3> {
    let tick = world
        .get_resource_ref::<crate::nav::NavGraph>()
        .map_or(0, |n| n.last_changed().get());
    let cached = world
        .get_resource::<GuidanceState>()
        .and_then(|g| g.route.as_ref())
        .filter(|(f, t, v, _)| {
            *v == tick && crate::nav::flat_distance(*f, from) < 0.4 && (*t - target).length() < 0.1
        })
        .map(|(_, _, _, p)| p.clone());
    let path = cached.unwrap_or_else(|| {
        let path = world
            .get_resource::<crate::nav::NavGraph>()
            .and_then(|n| n.path(from, n.standable_goal(target)));
        world.resource_mut::<GuidanceState>().route = Some((from, target, tick, path.clone()));
        path
    });
    path.and_then(|p| {
        p.into_iter()
            .find(|p| crate::nav::flat_distance(from, *p) > 0.5)
    })
}

#[derive(Component, Clone, Copy)]
enum PointerPart {
    Stem,
    Left,
    Right,
    Tip,
}

/// The tether begins at the card edge and ends on the physical target.
fn tether(card: Rect, target: Vec2) -> (Vec2, Vec2) {
    let delta = target - card.center();
    let half = card.size() * 0.5;
    let factor = (half.x / delta.x.abs().max(0.001)).min(half.y / delta.y.abs().max(0.001));
    (card.center() + delta * factor.min(1.0), target)
}

pub(super) fn pointer(world: &mut World, card: Entity, position: Vec2, size: Vec2, end: Vec2) {
    let (start, end) = tether(Rect::from_corners(position, position + size), end);
    let direction = (end - start).normalize_or_zero();
    let side = Vec2::new(-direction.y, direction.x);
    let children: Vec<_> = world
        .query::<(Entity, &PointerPart, &ChildOf)>()
        .iter(world)
        .filter(|(_, _, parent)| parent.parent() == card)
        .map(|(e, part, _)| (e, *part))
        .collect();
    for part in [
        PointerPart::Stem,
        PointerPart::Left,
        PointerPart::Right,
        PointerPart::Tip,
    ] {
        let (a, b) = match part {
            PointerPart::Stem => (start, end),
            PointerPart::Left => (end - direction * 9.0 + side * 5.0, end),
            PointerPart::Right => (end - direction * 9.0 - side * 5.0, end),
            PointerPart::Tip => (end, end),
        };
        let tip = matches!(part, PointerPart::Tip);
        let dimensions = if tip {
            Vec2::splat(12.0)
        } else {
            Vec2::new((b - a).length(), 2.0)
        };
        let centre = (a + b) * 0.5 - position;
        let node = Node {
            position_type: PositionType::Absolute,
            left: px(centre.x - dimensions.x * 0.5),
            top: px(centre.y - dimensions.y * 0.5),
            width: px(dimensions.x),
            height: px(dimensions.y),
            border: UiRect::all(px(if tip { 2.0 } else { 0.0 })),
            border_radius: BorderRadius::all(px(if tip { 6.0 } else { 0.0 })),
            ..default()
        };
        let rotation = if tip { 0.0 } else { (b - a).y.atan2((b - a).x) };
        let components = (
            node,
            UiTransform::from_rotation(Rot2::radians(rotation)),
            BackgroundColor(if tip { Color::NONE } else { ACCENT }),
            BorderColor::all(ACCENT),
            bevy::ui::FocusPolicy::Pass,
        );
        if let Some((e, _)) = children
            .iter()
            .find(|(_, p)| std::mem::discriminant(p) == std::mem::discriminant(&part))
        {
            world.entity_mut(*e).insert(components);
        } else {
            world.spawn((components, part, ChildOf(card)));
        }
    }
}

fn nearest(
    world: &mut World,
    origin: Vec3,
    accepts: impl Fn(&World, Entity) -> bool,
) -> Option<Entity> {
    let active = world
        .query_filtered::<(Entity, &crate::containers::ActiveHand), With<LocalPlayer>>()
        .iter(world)
        .next()
        .map(|(e, a)| (e, a.0));
    let candidates: Vec<_> = world
        .query::<(Entity, &Transform)>()
        .iter(world)
        .filter(|(e, _)| accepts(world, *e))
        .map(|(e, at)| (e, at.translation))
        .collect();
    candidates
        .into_iter()
        .filter_map(|(e, at)| {
            let rank = if let Some(slot) = world.get::<InventorySlot>(e) {
                if active
                    == Some((
                        slot.owner,
                        match slot.slot {
                            crate::containers::CarrySlot::Hand(h) => h,
                            _ => return Some((e, 2, 0.0)),
                        },
                    ))
                {
                    0
                } else {
                    1
                }
            } else if world.get::<HeldBy>(e).is_some() {
                1
            } else if world.get::<InSlot>(e).is_some() {
                3
            } else {
                4
            };
            let distance = if rank < 4 {
                0.0
            } else if let Some(nav) = world.get_resource::<crate::nav::NavGraph>() {
                crate::nav::floor_length(origin, &nav.path(origin, nav.standable_goal(at))?)
            } else {
                origin.distance(at)
            };
            Some((e, rank, distance))
        })
        .min_by(|a, b| {
            a.1.cmp(&b.1)
                .then(a.2.total_cmp(&b.2))
                .then(a.0.to_bits().cmp(&b.0.to_bits()))
        })
        .map(|v| v.0)
}

fn anchor(world: &World, entity: Entity, text: String) -> Option<(Vec3, String)> {
    let at = world.get::<Transform>(entity)?.translation;
    let height = if world.get::<Actor>(entity).is_some() {
        0.9
    } else if world.get::<Container>(entity).is_some() {
        0.0
    } else {
        0.35
    };
    Some((at + Vec3::Y * height, text))
}

/// Follow dropped items. A loaded sample points back to its machine for ejection;
/// a carried sample points onward to the next station. Names never read chemistry.
fn collect_item(
    world: &World,
    entity: Entity,
    name: &str,
    destination: Option<Entity>,
) -> Option<(Vec3, String)> {
    if let Some(slot) = world.get::<InSlot>(entity) {
        return (Some(slot.0) != destination)
            .then(|| anchor(world, slot.0, format!("Eject {name} · {{interact}}")))
            .flatten();
    }
    if world.get::<InventorySlot>(entity).is_some() || world.get::<HeldBy>(entity).is_some() {
        return None;
    }
    if let Some(stored) = world.get::<Stored>(entity) {
        return anchor(world, stored.0, format!("Collect {name} · {{interact}}"));
    }
    anchor(world, entity, format!("Pick up {name} · {{interact}}"))
}

fn item_selection(world: &mut World, stage: &Stage, eye: Vec3) -> (Option<Entity>, &'static str) {
    match stage.goal {
        Goal::Select | Goal::TwoBeakers => (
            nearest(world, eye, |w, e| {
                w.get::<Container>(e)
                    .is_some_and(|c| c.kind == ContainerKind::Beaker && c.solution.is_empty())
                    && w.get::<InventorySlot>(e).is_none()
                    && w.get::<HeldBy>(e).is_none()
                    && w.get::<InSlot>(e).is_none()
            }),
            if stage.goal == Goal::Select {
                "second beaker"
            } else {
                "empty beaker"
            },
        ),
        Goal::Pickup | Goal::InaprovalineBatch => (
            nearest(world, eye, |w, e| {
                w.get::<Container>(e)
                    .is_some_and(|c| c.kind == ContainerKind::Beaker && c.solution.is_empty())
            }),
            "empty beaker",
        ),
        Goal::AnalyzeMistake | Goal::StaleReport | Goal::Reanalyzed => (
            nearest(world, eye, |w, e| w.get::<MistakeSample>(e).is_some()),
            "bottle labelled Kelotane - practice sample",
        ),
        Goal::Warm | Goal::Cool | Goal::RemovedWarm => (
            nearest(world, eye, |w, e| {
                w.get::<PracticeSample>(e) == Some(&PracticeSample::Thermal)
            }),
            "Nitrogen sample",
        ),
        Goal::PhShift | Goal::PhReturn => (
            nearest(world, eye, |w, e| {
                w.get::<PracticeSample>(e) == Some(&PracticeSample::Ph)
            }),
            "Water sample",
        ),
        Goal::TwoForms => (
            nearest(world, eye, |w, e| {
                w.get::<Container>(e).is_some_and(|c| {
                    // Visible volume and glassware, never unmeasured reagent identity.
                    matches!(
                        c.kind,
                        ContainerKind::Beaker | ContainerKind::Bottle | ContainerKind::LargeBeaker
                    ) && !c.solution.is_empty()
                })
            }),
            "sample",
        ),
        Goal::Inspect | Goal::Deliver => (
            nearest(world, eye, |w, e| {
                w.resource::<Runner>().evidence.packages.contains(&e)
            }),
            "bottle",
        ),
        Goal::Treated => (
            nearest(world, eye, |w, e| {
                w.get::<Container>(e)
                    .is_some_and(|c| c.kind == ContainerKind::Syringe && !c.solution.is_empty())
            }),
            "syringe",
        ),
        Goal::Ground => (
            nearest(world, eye, |w, e| {
                w.get::<crate::produce::Produce>(e).is_some()
            }),
            "Aloe",
        ),
        Goal::Printed => (
            nearest(world, eye, |w, e| {
                w.get::<crate::analysis_reports::AnalysisReport>(e)
                    .is_some()
            }),
            "printed report",
        ),
        Goal::Puddle => (
            nearest(world, eye, |w, e| {
                w.get::<crate::labels::Label>(e)
                    .is_some_and(|l| l.0 == "Water - spill practice")
            }),
            "Water beaker",
        ),
        _ => (None, "item"),
    }
}

fn target(world: &mut World, stage: &Stage, eye: Vec3) -> Option<(Vec3, String)> {
    let destination = world
        .query::<(Entity, &crate::lab::MachineSpotId)>()
        .iter(world)
        .find(|(_, id)| id.0 == stage.focus)
        .map(|(e, _)| e)
        .or_else(|| {
            world
                .query::<(Entity, &crate::rogue_ai::AiDevice)>()
                .iter(world)
                .find(|(_, device)| device.spot == stage.focus)
                .map(|(e, _)| e)
        });
    let (item, name) = item_selection(world, stage, eye);
    if matches!(stage.goal, Goal::Select | Goal::TwoBeakers) {
        let full = world
            .query::<&InventorySlot>()
            .iter(world)
            .filter(|slot| slot.slot.is_hand())
            .count();
        if full >= 2 {
            return None;
        }
    }
    if let Some(item) = item {
        if let Some(slot) = world.get::<InventorySlot>(item) {
            let active = world
                .get::<crate::containers::ActiveHand>(slot.owner)
                .map(|a| crate::containers::CarrySlot::Hand(a.0));
            if Some(slot.slot) != active {
                return None;
            }
        }
        if let Some(target) = collect_item(world, item, name, destination) {
            return Some(target);
        }
    }
    // Reading and inventory-only objectives have no world destination.
    if matches!(stage.goal, Goal::Select | Goal::Directory | Goal::Inspect) {
        return None;
    }
    if let Some(entity) = destination {
        return anchor(world, entity, stage.marker.clone());
    }
    let actor = match stage.focus.as_str() {
        "instructor" => Some(Actor::Instructor),
        "customer" => Some(Actor::Customer),
        "patient" => Some(Actor::Patient),
        "cleanup" => Some(Actor::Cleanup),
        _ => None,
    };
    if let Some(kind) = actor {
        // Use the current person, so the marker follows the next practice customer.
        let entity = nearest(world, eye, |w, e| {
            w.get::<Actor>(e) == Some(&kind)
                && (kind != Actor::Customer
                    || w.get::<crate::orders::Order>(e).is_some()
                    || w.get::<crate::order_intake::PendingOrder>(e).is_some())
        })?;
        return anchor(world, entity, stage.marker.clone());
    }
    world
        .resource::<TrainingSpots>()
        .0
        .get(&stage.focus)
        .map(|at| (at.translation + Vec3::Y * 0.4, stage.marker.clone()))
}

pub(super) fn inventory_instruction(world: &mut World, stage: &Stage) -> Option<String> {
    let (player, eye, active) = world
        .query_filtered::<(Entity, &Transform, &crate::containers::ActiveHand), With<LocalPlayer>>()
        .iter(world)
        .next()
        .map(|(e, t, a)| (e, t.translation, a.0))?;
    if stage.goal == Goal::Select {
        let full = world
            .query::<&InventorySlot>()
            .iter(world)
            .filter(|s| s.owner == player && s.slot.is_hand())
            .count();
        return (full >= 2 && active != crate::containers::Hand::Left)
            .then(|| "Both hands are full. Use {switch} to activate your left hand.".into());
    }
    let (item, name) = item_selection(world, stage, eye);
    let slot = world.get::<InventorySlot>(item?)?;
    if slot.owner != player {
        return None;
    }
    match slot.slot {
        crate::containers::CarrySlot::Pack(n) => Some(format!("Your {name} is in backpack slot {}. Open {{book}} > Backpack and move it into a hand, then close the book.", n + 1)),
        crate::containers::CarrySlot::Hand(hand) if hand != active => Some(format!("Your {name} is in the other hand. Use {{switch}} before continuing.")),
        _ => None,
    }
}

pub(super) fn draw(world: &mut World) {
    let allowed = world.get_resource::<Runner>().is_some_and(|r| !r.finished)
        && !world.resource::<crate::settings::Paused>().0
        && world
            .get_resource::<Runner>()
            .is_some_and(|r| r.lesson != "independent" || r.hint > 0);
    world.resource_mut::<GuidanceState>().feedback.clear();
    let stage = allowed
        .then(|| {
            let r = world.resource::<Runner>();
            world
                .resource::<Lessons>()
                .0
                .iter()
                .find(|l| l.id == r.lesson)
                .and_then(|l| l.stages.get(r.stage))
                .cloned()
        })
        .flatten();
    let player = world
        .query_filtered::<(&Transform, &InteractionMode), With<LocalPlayer>>()
        .iter(world)
        .next()
        .map(|(t, m)| (t.translation, m.is_roaming()));
    let selected = stage.and_then(|stage| {
        player
            .filter(|p| p.1)
            .and_then(|p| target(world, &stage, p.0))
    });
    let existing = world
        .query_filtered::<Entity, With<Callout>>()
        .iter(world)
        .next();
    let Some((mut at, text)) = selected else {
        if let Some(e) = existing {
            world.entity_mut(e).insert(Visibility::Hidden);
        }
        return;
    };
    let Some((camera, transform)) = world
        .query_filtered::<(&Camera, &GlobalTransform), With<crate::player::PlayerCamera>>()
        .iter(world)
        .next()
        .map(|(c, t)| (c.clone(), *t))
    else {
        return;
    };
    let Some(viewport) = camera.logical_viewport_rect() else {
        return;
    };
    let scale = world.get_resource::<UiScale>().map_or(1.0, |s| s.0);
    let size = viewport.size() / scale;
    let blocked = world
        .query::<(&Transform, &crate::lab::Solid)>()
        .iter(world)
        .any(|(t, s)| {
            // A fixture must not occlude its own centre label.
            let inside = (at - t.translation)
                .abs()
                .cmple(s.half_extents + Vec3::splat(0.02))
                .all();
            !inside
                && crate::interaction::authority_segment_blocked(
                    transform.translation(),
                    at,
                    t.translation,
                    s.half_extents,
                )
        });
    let mut navigation = blocked;
    if blocked {
        let from = player.unwrap().0;
        let Some(next) = waypoint(world, from, at) else {
            if let Some(e) = existing {
                world.entity_mut(e).insert(Visibility::Hidden);
            }
            world.resource_mut::<GuidanceState>().feedback =
                "No reachable route is available. Training help can restart the exercise.".into();
            return;
        };
        at = next + Vec3::Y * 0.25;
    }
    let expanded = crate::textbook::expand_for_input(
        &text,
        world.resource::<crate::settings::Settings>(),
        world.get_resource::<crate::local_input::presentation::InstructionBindings>(),
    );
    let point = camera
        .world_to_viewport(&transform, at)
        .ok()
        .map(|p| crate::ui::projected::to_ui(p, viewport, scale));
    let on_screen = point.is_some_and(|p| p.cmpge(Vec2::ZERO).all() && p.cmple(size).all());
    navigation |= !on_screen;
    let local = transform.affine().inverse().transform_point3(at);
    let mut direction = point.map_or(Vec2::new(local.x, -local.y), |p| p - size * 0.5);
    if local.z > 0.0 || direction.length_squared() < 0.001 {
        direction = Vec2::new(if local.x < 0.0 { -1.0 } else { 1.0 }, 0.0);
    }
    let content = if navigation {
        format!("Route to {expanded}")
    } else {
        expanded
    };
    let entity = existing.unwrap_or_else(|| {
        let card = world
            .spawn((
                Callout {
                    content: String::new(),
                },
                crate::until_we_leave_the_lab(),
                GlobalZIndex(11),
                bubble(),
            ))
            .id();
        world.spawn((CalloutText, bubble_text(), ChildOf(card)));
        card
    });
    if world
        .get::<Callout>(entity)
        .is_some_and(|c| c.content != content)
    {
        world.entity_mut(entity).insert((
            Callout {
                content: content.clone(),
            },
            Visibility::Hidden,
        ));
        let text = world
            .query_filtered::<(Entity, &ChildOf), With<CalloutText>>()
            .iter(world)
            .find(|(_, parent)| parent.parent() == entity)
            .map(|(e, _)| e);
        if let Some(text) = text {
            world.entity_mut(text).insert(Text::new(content));
        }
        return;
    }
    let measured = world
        .get::<ComputedNode>(entity)
        .map_or(Vec2::ZERO, |n| n.size() * n.inverse_scale_factor());
    let obstacles = crate::ui::projected::bounds(world);
    let placement = if on_screen {
        crate::ui::projected::place(point.unwrap(), measured, size, &obstacles)
    } else {
        crate::ui::projected::edge(direction, size, measured, &obstacles)
    };
    if let Some(position) = placement {
        let end = if on_screen {
            point.unwrap()
        } else {
            (position
                + measured * 0.5
                + direction.normalize_or_zero() * (measured.max_element() * 0.5 + 18.0))
                .clamp(Vec2::splat(4.0), size - Vec2::splat(4.0))
        };
        pointer(world, entity, position, measured, end);
        let point = position;
        let mut node = world.get_mut::<Node>(entity).unwrap();
        node.left = px(point.x);
        node.top = px(point.y);
        let seconds = world.resource::<Time>().elapsed_secs();
        world
            .entity_mut(entity)
            .insert((Visibility::Visible, glow(seconds)));
    } else {
        world.entity_mut(entity).insert(Visibility::Hidden);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(lesson: &str, goal: Goal) -> (World, Stage) {
        let mut world = World::new();
        let lessons = Lessons::default();
        let stage = lessons
            .0
            .iter()
            .find(|l| l.id == lesson)
            .unwrap()
            .stages
            .iter()
            .find(|s| s.goal == goal)
            .unwrap()
            .clone();
        world.insert_resource(lessons);
        world.insert_resource(Runner::new(lesson.into()));
        world.init_resource::<TrainingSpots>();
        (world, stage)
    }

    #[test]
    fn pointer_ends_on_the_item_for_every_card_position() {
        let target = Vec2::new(400.0, 300.0);
        for position in [
            Vec2::new(300.0, 180.0),
            Vec2::new(460.0, 260.0),
            Vec2::new(120.0, 260.0),
            Vec2::new(300.0, 360.0),
        ] {
            let card = Rect::from_corners(position, position + Vec2::new(240.0, 70.0));
            let (start, end) = tether(card, target);
            assert_eq!(end, target);
            assert!(card.contains(start));
            assert!(
                (start.x - card.min.x).abs() < 0.01
                    || (start.x - card.max.x).abs() < 0.01
                    || (start.y - card.min.y).abs() < 0.01
                    || (start.y - card.max.y).abs() < 0.01
            );
        }
    }

    #[test]
    fn marker_follows_dropped_glassware_then_points_to_its_destination() {
        let (mut world, stage) = setup("independent", Goal::InaprovalineBatch);
        let chemmaster5000 = world
            .spawn((
                crate::lab::MachineSpotId(stage.focus.clone()),
                Transform::from_xyz(4.0, 1.0, 0.0),
            ))
            .id();
        let beaker = world
            .spawn((
                Container::new(ContainerKind::Beaker),
                Transform::from_xyz(1.0, 1.0, 0.0),
            ))
            .id();
        let first = target(&mut world, &stage, Vec3::ZERO).unwrap();
        assert_eq!(first.0.x, 1.0);
        assert!(first.1.starts_with("Pick up empty beaker"));
        world.get_mut::<Transform>(beaker).unwrap().translation.x = 2.0;
        assert_eq!(target(&mut world, &stage, Vec3::ZERO).unwrap().0.x, 2.0);
        let owner = world.spawn(crate::containers::ActiveHand::default()).id();
        world.entity_mut(beaker).insert(InventorySlot {
            owner,
            slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
        });
        let carrying = target(&mut world, &stage, Vec3::ZERO).unwrap();
        assert_eq!(
            carrying.0.x,
            world
                .get::<Transform>(chemmaster5000)
                .unwrap()
                .translation
                .x
        );
        assert!(carrying.1.starts_with("Use ChemMaster 5000"));
        let other = world.spawn(Transform::from_xyz(6.0, 1.0, 0.0)).id();
        world
            .entity_mut(beaker)
            .remove::<InventorySlot>()
            .insert(InSlot(other));
        let loaded_elsewhere = target(&mut world, &stage, Vec3::ZERO).unwrap();
        assert_eq!(loaded_elsewhere.0.x, 6.0);
        assert!(loaded_elsewhere.1.starts_with("Eject empty beaker"));
    }

    #[test]
    fn sample_marker_never_reveals_unmeasured_contents() {
        let (mut world, stage) = setup("mistake", Goal::AnalyzeMistake);
        world.spawn((
            crate::lab::MachineSpotId(stage.focus.clone()),
            Transform::from_xyz(4.0, 1.0, 0.0),
        ));
        world.spawn((
            MistakeSample,
            Container::new(ContainerKind::Bottle),
            crate::labels::Label("Kelotane".into()),
            Transform::from_xyz(1.0, 1.0, 0.0),
        ));
        let (_, text) = target(&mut world, &stage, Vec3::ZERO).unwrap();
        assert_eq!(
            text,
            "Pick up bottle labelled Kelotane - practice sample · {interact}"
        );
        let mut settings = crate::settings::Settings::default();
        settings.bindings.interact = KeyCode::KeyJ;
        assert_eq!(
            crate::textbook::expand(&text, &settings),
            "Pick up bottle labelled Kelotane - practice sample · J"
        );
    }
}
