//! Hover-only explanatory bubbles shared by the recipe book's icon language.

use accesskit::{Node as AccessNode, Role};
use bevy::a11y::AccessibilityNode;
use bevy::input::mouse::MouseWheel;
use bevy::prelude::*;

use super::{PANEL_BG, TEXT, TEXT_DIM};

const TOOLTIP_DELAY_SECONDS: f32 = 0.2;
const TOOLTIP_WIDTH: f32 = 286.0;
const TOOLTIP_ESTIMATED_HEIGHT: f32 = 104.0;
const TOOLTIP_CURSOR_GAP: f32 = 14.0;
/// How long a bubble outlives its source being despawned. A panel rebuilt
/// under a still pointer (any signature change: an order, a standing tick)
/// respawns every source, and the replacement is not `Hovered` until picking
/// runs a frame later. Longer than that gap, short enough that a bubble does
/// not visibly outlast a closed panel.
const REBUILD_GRACE_SECONDS: f32 = 0.15;

#[derive(Component, Clone, Debug)]
pub(super) struct TooltipSource {
    pub(super) title: String,
    pub(super) body: String,
}

impl TooltipSource {
    pub(super) fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }
}

#[derive(Component)]
pub(super) struct TooltipRoot;

#[derive(Resource, Default)]
pub(super) struct TooltipState {
    hovered: Option<Entity>,
    elapsed: f32,
    visible_for: Option<Entity>,
    /// Time spent waiting for a despawned source's replacement.
    orphaned: f32,
}

pub(super) fn accessibility_label(label: impl Into<String>, role: Role) -> AccessibilityNode {
    let mut node = AccessNode::new(role);
    node.set_label(label.into());
    AccessibilityNode::from(node)
}

fn clear_tooltip(
    commands: &mut Commands,
    roots: &Query<Entity, With<TooltipRoot>>,
    state: &mut TooltipState,
) {
    for root in roots {
        commands.entity(root).despawn();
    }
    state.visible_for = None;
}

/// Shows at most one bubble, only after a stable 200 ms hover. The bubble is
/// pick-through, so appearing under the pointer cannot manufacture a hover
/// exit/re-entry flicker on its own source.
#[allow(clippy::too_many_arguments)]
pub(super) fn update_tooltips(
    mut commands: Commands,
    time: Res<Time<Real>>,
    focus: Option<Res<bevy::input_focus::InputFocus>>,
    focus_visible: Option<Res<bevy::input_focus::InputFocusVisible>>,
    input: Option<Res<crate::local_input::LocalInputFrame>>,
    scale: Option<Res<UiScale>>,
    windows: Query<&Window>,
    mut wheel: MessageReader<MouseWheel>,
    sources: Query<(Entity, &Interaction, &TooltipSource)>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    roots: Query<Entity, With<TooltipRoot>>,
    mut state: ResMut<TooltipState>,
) {
    if wheel.read().next().is_some() {
        state.hovered = None;
        state.elapsed = 0.0;
        state.orphaned = 0.0;
        clear_tooltip(&mut commands, &roots, &mut state);
        return;
    }

    // Focus is *always* set — `prepare_menu_navigation` restores it to the
    // first eligible button whenever a panel opens, so a controller always has
    // somewhere to start. Reading it unconditionally pinned a bubble to that
    // button on every freshly-opened panel, with nothing hovering it and no
    // way to dismiss it. `InputFocusVisible` is the existing answer to "is the
    // player actually navigating?", and the focus ring already follows it.
    let focused_source = focus
        .as_ref()
        .filter(|_| focus_visible.is_none_or(|visible| visible.0))
        .and_then(|f| f.get())
        .filter(|e| sources.contains(*e));
    let pointer_source = sources
        .iter()
        .find(|(_, interaction, _)| **interaction == Interaction::Hovered)
        .map(|(entity, _, _)| entity);
    let hovered = if input
        .as_ref()
        .is_some_and(|i| i.controller != crate::local_input::ControllerSource::None)
    {
        focused_source.or(pointer_source)
    } else {
        pointer_source.or(focused_source)
    };

    if hovered != state.hovered {
        // A pointer leaving leaves its source behind; a rebuild despawns it.
        let rebuilt = state.visible_for.is_some()
            && state
                .hovered
                .is_some_and(|source| !sources.contains(source));
        if rebuilt && hovered.is_none() && state.orphaned < REBUILD_GRACE_SECONDS {
            state.orphaned += time.delta_secs();
            return;
        }
        state.orphaned = 0.0;
        state.hovered = hovered;
        // The replacement redraws this frame, with no hover delay, so the
        // old bubble and the new one swap without a blank frame between.
        state.elapsed = if rebuilt { TOOLTIP_DELAY_SECONDS } else { 0.0 };
        clear_tooltip(&mut commands, &roots, &mut state);
    }

    let Some(source_entity) = hovered else {
        return;
    };
    if state.visible_for == Some(source_entity) {
        return;
    }

    state.elapsed += time.delta_secs();
    if state.elapsed < TOOLTIP_DELAY_SECONDS {
        return;
    }

    let Ok((_, _, source)) = sources.get(source_entity) else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let ui_scale = scale.as_ref().map_or(1.0, |s| s.0);
    let focused = focus.as_ref().and_then(|f| f.get()) == Some(source_entity);
    let anchor = if focused {
        nodes.get(source_entity).ok().map(|(node, transform)| {
            (transform.translation + Vec2::new(node.size().x * 0.5, 0.0))
                * node.inverse_scale_factor()
        })
    } else {
        window.cursor_position().map(|p| p / ui_scale)
    };
    let Some(cursor) = anchor else {
        return;
    };

    let left = if cursor.x + TOOLTIP_CURSOR_GAP + TOOLTIP_WIDTH <= window.width() / ui_scale {
        cursor.x + TOOLTIP_CURSOR_GAP
    } else {
        (cursor.x - TOOLTIP_CURSOR_GAP - TOOLTIP_WIDTH).max(8.0)
    };
    let top =
        if cursor.y + TOOLTIP_CURSOR_GAP + TOOLTIP_ESTIMATED_HEIGHT <= window.height() / ui_scale {
            cursor.y + TOOLTIP_CURSOR_GAP
        } else {
            (cursor.y - TOOLTIP_CURSOR_GAP - TOOLTIP_ESTIMATED_HEIGHT).max(8.0)
        };

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(left),
                top: px(top),
                width: px(TOOLTIP_WIDTH),
                padding: UiRect::axes(px(12), px(10)),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(PANEL_BG),
            BorderColor::all(Color::srgb(0.32, 0.55, 0.70)),
            GlobalZIndex(950),
            Pickable::IGNORE,
            TooltipRoot,
            super::super::until_we_leave_the_lab(),
        ))
        .with_children(|bubble| {
            bubble.spawn((
                Text::new(source.title.clone()),
                TextFont::from_font_size(14.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
            bubble.spawn((
                Text::new(source.body.clone()),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
                Pickable::IGNORE,
            ));
        });
    state.visible_for = Some(source_entity);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn tooltip_delay_is_short_but_not_instant() {
        assert_eq!(TOOLTIP_DELAY_SECONDS, 0.2);
    }

    #[test]
    fn edge_placement_has_a_safe_fallback() {
        let cursor = Vec2::new(1272.0, 712.0);
        let left = (cursor.x - TOOLTIP_CURSOR_GAP - TOOLTIP_WIDTH).max(8.0);
        let top = (cursor.y - TOOLTIP_CURSOR_GAP - TOOLTIP_ESTIMATED_HEIGHT).max(8.0);
        assert!(left >= 8.0);
        assert!(top >= 8.0);
        assert!(left + TOOLTIP_WIDTH <= 1280.0);
        assert!(top + TOOLTIP_ESTIMATED_HEIGHT <= 720.0);
    }

    #[test]
    fn hover_shows_one_bubble_and_exit_clears_it() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<TooltipState>()
            .add_message::<MouseWheel>()
            .add_systems(Update, update_tooltips);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(320.0, 240.0)));
        app.world_mut().spawn(window);
        let source = app
            .world_mut()
            .spawn((
                Interaction::Hovered,
                TooltipSource::new("Catalyst", "Required, but not consumed."),
            ))
            .id();
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(210));
        app.update();

        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<TooltipRoot>>()
                .iter(app.world())
                .count(),
            1
        );

        app.world_mut().entity_mut(source).insert(Interaction::None);
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<TooltipRoot>>()
                .iter(app.world())
                .count(),
            0
        );
    }

    /// A panel rebuilds under a still pointer whenever its signature moves (an
    /// order arriving, a standing tick). The bubble must swap to the respawned
    /// source without a blank frame, and still go once nothing replaces it.
    #[test]
    fn a_panel_rebuild_under_the_pointer_never_blinks_the_bubble() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<TooltipState>()
            .add_message::<MouseWheel>()
            .add_systems(Update, update_tooltips);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(320.0, 240.0)));
        app.world_mut().spawn(window);
        let source = || {
            (
                Interaction::Hovered,
                TooltipSource::new("Catalyst", "Required, but not consumed."),
            )
        };
        let old = app.world_mut().spawn(source()).id();
        let frame = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(16));
            app.update();
            app.world_mut()
                .query_filtered::<Entity, With<TooltipRoot>>()
                .iter(app.world())
                .count()
        };
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(210));
        app.update();

        // The rebuild: old source gone, its replacement not yet picked.
        app.world_mut().entity_mut(old).despawn();
        let new = app.world_mut().spawn(source()).id();
        app.world_mut().entity_mut(new).insert(Interaction::None);
        assert_eq!(frame(&mut app), 1, "the gap frame keeps the bubble");
        app.world_mut().entity_mut(new).insert(Interaction::Hovered);
        assert_eq!(frame(&mut app), 1, "the replacement takes over at once");
        assert_eq!(
            app.world().resource::<TooltipState>().visible_for,
            Some(new)
        );

        // The panel closes: nothing replaces the source.
        app.world_mut().entity_mut(new).despawn();
        let mut frames = 0;
        while frame(&mut app) == 1 {
            frames += 1;
            assert!(frames < 20, "a closed panel's bubble must not linger");
        }
    }

    /// A panel that opens under a mouse pointer must not pin a bubble to
    /// whatever button `prepare_menu_navigation` happened to focus.
    ///
    /// That focus is always set — it is what a controller would start on — so
    /// reading it unconditionally showed a tooltip with nothing hovered, and
    /// moving the mouse away never dismissed it because nothing about the
    /// focus had changed. The bug was visible on every panel in the game.
    #[test]
    fn an_unfocused_pointer_session_shows_no_tooltip_at_all() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<bevy::input_focus::InputFocus>()
            // What the mouse-and-keyboard player has: focus is set, but the
            // ring — and so the tooltip — is not being shown.
            .insert_resource(bevy::input_focus::InputFocusVisible(false))
            .init_resource::<TooltipState>()
            .add_message::<MouseWheel>()
            .add_systems(Update, update_tooltips);
        app.world_mut().spawn(Window::default());
        let entity = app
            .world_mut()
            .spawn((
                Interaction::None,
                TooltipSource::new("Pack 4", "Empty."),
                ComputedNode::default(),
                UiGlobalTransform::from_xy(400.0, 300.0),
            ))
            .id();
        app.world_mut()
            .resource_mut::<bevy::input_focus::InputFocus>()
            .set(entity, bevy::input_focus::FocusCause::Navigated);
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(400));
        app.update();

        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<TooltipRoot>>()
                .iter(app.world())
                .count(),
            0,
            "focus alone must not raise a bubble while the focus ring is hidden"
        );
    }

    #[test]
    fn focused_tooltip_appears_without_a_cursor_and_with_paused_game_time() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<Time<Virtual>>()
            .init_resource::<bevy::input_focus::InputFocus>()
            // The controller case: the player is navigating, so the ring is
            // shown and the bubble follows it.
            .insert_resource(bevy::input_focus::InputFocusVisible(true))
            .init_resource::<TooltipState>()
            .insert_resource(UiScale(1.25))
            .add_message::<MouseWheel>()
            .add_systems(Update, update_tooltips);
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.world_mut().spawn(Window::default());
        let entity = app
            .world_mut()
            .spawn((
                Interaction::None,
                TooltipSource::new("Focused", "Controller tooltip"),
                ComputedNode::default(),
                UiGlobalTransform::from_xy(400.0, 300.0),
            ))
            .id();
        app.world_mut()
            .resource_mut::<bevy::input_focus::InputFocus>()
            .set(entity, bevy::input_focus::FocusCause::Navigated);
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(210));
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<TooltipRoot>>()
                .iter(app.world())
                .count(),
            1
        );
    }
}
