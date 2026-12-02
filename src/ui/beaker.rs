//! The animated beaker preview used by machine panels.

use super::*;

pub(super) const BEAKER_PREVIEW_WIDTH: f32 = 64.0;
pub(super) const BEAKER_PREVIEW_HEIGHT: f32 = 96.0;
pub(super) const BEAKER_BORDER_WIDTH: f32 = 2.0;
const INSTRUMENT_PREVIEW_WIDTH: f32 = 46.0;
// The glass's own corners, echoed on `BeakerFill` (bottom only - a liquid's
// top edge is its flat surface, not a rounded lip) so the fill reads as
// poured into this exact vessel rather than an unrelated rectangle clipped
// inside it.
pub(super) const BEAKER_TOP_RADIUS: f32 = 4.0;
pub(super) const BEAKER_BOTTOM_RADIUS: f32 = 16.0;
pub(super) const BEAKER_BUBBLE_COUNT: usize = 5;
pub(super) const BEAKER_BUBBLE_RISE_SECS: f32 = 2.4;
pub(super) const BEAKER_HAZARD_ALPHA_MIN: f32 = 0.12;
pub(super) const BEAKER_HAZARD_ALPHA_MAX: f32 = 0.42;
pub(super) const BEAKER_HAZARD_HZ: f32 = 2.2;

/// Which loaded container a beaker-preview piece belongs to, carried
/// directly on every per-frame-mutated part rather than looked up through
/// the hierarchy - keeps `animate_beaker_previews` a flat query per part,
/// like `DamageBar`/`TempSliderFill`. Mirrors `LiquidVisual { container }`
/// (`src/containers/mod.rs`), the 3D-mesh version of this same fill. Unlike
/// the always-alone `TempSlider`, more than one beaker preview can be alive
/// at once - a delivery window's trays.
#[derive(Component, Clone, Copy)]
pub(super) struct BeakerOf(pub(super) Entity);

/// Rectangular clipping window whose height is volume/capacity. Its child is a
/// full-height [`BeakerFill`] so the rounded lower silhouette never gets
/// rescaled at low volumes.
#[derive(Component, Clone, Copy)]
pub(super) struct BeakerFillMask {
    pub(super) inner_height: f32,
    minimum_visible: f32,
}

/// One continuous, vessel-shaped liquid layer revealed through
/// [`BeakerFillMask`]. The `bevy_ui` counterpart to `update_liquid_visuals`'s
/// mesh scale/tint (`src/containers/mod.rs`).
#[derive(Component)]
pub(super) struct BeakerFill;

/// The outer glass, retinted from live temperature via `BoxShadow`.
#[derive(Component)]
pub(super) struct BeakerGlow;

/// Full-cover translucent overlay, alpha-pulsed while the loaded solution is
/// primed for a hazardous reaction.
#[derive(Component)]
pub(super) struct BeakerHazardFlash;

/// One rising bubble. `seed` (0..1, evenly spaced across
/// `BEAKER_BUBBLE_COUNT`) offsets its phase and horizontal column so a
/// beaker's bubbles never move in lockstep. Deterministic rather than
/// `rand`-seeded - nothing here needs to differ run to run, and `rand` is
/// not otherwise a dependency of this module.
#[derive(Component)]
pub(super) struct BeakerBubble {
    pub(super) seed: f32,
    pub(super) inner_width: f32,
    pub(super) inner_height: f32,
    pub(super) bottom_radius: f32,
    pub(super) size: f32,
}

pub(super) fn beaker_fill_height(fill: f32, inner_height: f32) -> f32 {
    fill.clamp(0.0, 1.0) * inner_height.max(0.0)
}

pub(super) fn beaker_wall_inset(height_above_bottom: f32, bottom_radius: f32) -> f32 {
    let radius = bottom_radius.max(0.0);
    let height = height_above_bottom.max(0.0);
    if radius == 0.0 || height >= radius {
        return 0.0;
    }
    let from_center = height - radius;
    radius
        - (radius * radius - from_center * from_center)
            .max(0.0)
            .sqrt()
}

/// Centrepiece live preview of a loaded container, spawned beside - never
/// instead of - a panel's own compact text readout. `container` is the
/// loaded container's entity, already computed by `sync_panel` as
/// `loaded_entity`/`loaded_entity_b`, or `None` to draw a dim static
/// placeholder with no marker components at all, so an idle machine costs
/// `animate_beaker_previews` nothing to skip.
///
/// Deliberately takes no solution/reacting/hazard data of its own: every
/// dynamic pixel is repainted every frame by `animate_beaker_previews`
/// straight from a fresh container lookup, so nothing here can go stale
/// between `sync_panel` rebuilds.
pub(super) fn beaker_preview(panel: &mut ChildSpawnerCommands, container: Option<Entity>) {
    beaker_preview_sized(
        panel,
        container,
        BEAKER_PREVIEW_WIDTH,
        BEAKER_PREVIEW_HEIGHT,
    );
}

/// Scaled form used when a machine treats the vessel as its main instrument
/// instead of a supporting thumbnail. Dynamic fill and hazard behavior remain
/// shared with every compact preview through the same marker components.
pub(crate) fn beaker_preview_sized(
    panel: &mut ChildSpawnerCommands,
    container: Option<Entity>,
    width: f32,
    height: f32,
) {
    liquid_preview(
        panel,
        container,
        width,
        height,
        InstrumentGlass::Beaker,
        true,
    );
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstrumentGlass {
    Beaker,
    Cylinder,
}

pub(crate) fn instrument_preview(
    panel: &mut ChildSpawnerCommands,
    container: Option<Entity>,
    shape: InstrumentGlass,
) {
    let (width, height) = match shape {
        InstrumentGlass::Beaker => (INSTRUMENT_PREVIEW_WIDTH, 49.0),
        InstrumentGlass::Cylinder => (30.0, 40.0),
    };
    liquid_preview(panel, container, width, height, shape, false);
}

fn liquid_preview(
    panel: &mut ChildSpawnerCommands,
    container: Option<Entity>,
    width: f32,
    height: f32,
    shape: InstrumentGlass,
    show_reward: bool,
) {
    let scale = (width / BEAKER_PREVIEW_WIDTH).clamp(1.0, 2.5);
    let (top_radius, bottom_radius, edge, minimum_visible) = match shape {
        InstrumentGlass::Beaker => (
            (BEAKER_TOP_RADIUS * scale).min(8.0),
            (BEAKER_BOTTOM_RADIUS * scale).min(30.0),
            Color::srgba(1.0, 1.0, 1.0, 0.16),
            0.0,
        ),
        InstrumentGlass::Cylinder => (5.0, 5.0, Color::srgba(0.89, 0.72, 0.43, 0.73), 4.0),
    };
    let bubble_size = (6.0 * scale.sqrt()).min(9.0);
    let inner_width = (width - BEAKER_BORDER_WIDTH * 2.0).max(0.0);
    let inner_height = (height - BEAKER_BORDER_WIDTH * 2.0).max(0.0);
    let inner_top_radius = (top_radius - BEAKER_BORDER_WIDTH).max(0.0);
    let inner_bottom_radius = (bottom_radius - BEAKER_BORDER_WIDTH).max(0.0);
    // The glass over its reward bar, as one column in the caller's layout.
    let mut stack = panel.spawn(Node {
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::Center,
        row_gap: px(4),
        flex_shrink: 0.0,
        min_width: px(if show_reward { width } else { INSTRUMENT_PREVIEW_WIDTH }),
        ..default()
    });
    stack.with_children(|panel| {
        let mut glass = panel.spawn((
            Node {
                position_type: PositionType::Relative,
                width: px(width),
                height: px(height),
                flex_shrink: 0.0,
                border: UiRect::all(px(BEAKER_BORDER_WIDTH)),
                border_radius: BorderRadius {
                    top_left: px(top_radius),
                    top_right: px(top_radius),
                    bottom_left: px(bottom_radius),
                    bottom_right: px(bottom_radius),
                },
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(Color::srgba(0.09, 0.10, 0.13, 0.65)),
            BorderColor::all(edge),
        ));
        if !show_reward {
            glass.insert(shape);
        }
        let Some(entity) = container else {
            return; // Dim static glass outline; nothing to animate.
        };
        glass.insert((
            BeakerOf(entity),
            BeakerGlow,
            BoxShadow::default(),
            Interaction::default(),
            TooltipSource::new("Contents", ""),
        ));
        glass.with_children(|glass| {
            glass
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        bottom: px(0),
                        height: px(0),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    BeakerOf(entity),
                    BeakerFillMask {
                        inner_height,
                        minimum_visible,
                    },
                ))
                .with_children(|mask| {
                    mask.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            right: px(0),
                            bottom: px(0),
                            height: px(inner_height),
                            border_radius: BorderRadius {
                                top_left: px(inner_top_radius),
                                top_right: px(inner_top_radius),
                                bottom_left: px(inner_bottom_radius),
                                bottom_right: px(inner_bottom_radius),
                            },
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                        BeakerOf(entity),
                        BeakerFill,
                    ));
                });
            for i in 0..BEAKER_BUBBLE_COUNT {
                glass.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(bubble_size),
                        height: px(bubble_size),
                        left: percent(50.0),
                        bottom: px(0),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    BackgroundColor(Color::NONE),
                    BeakerOf(entity),
                    BeakerBubble {
                        seed: i as f32 / BEAKER_BUBBLE_COUNT as f32,
                        inner_width,
                        inner_height,
                        bottom_radius: inner_bottom_radius,
                        size: bubble_size,
                    },
                ));
            }
            // Spawned last so it paints on top of the fill and bubbles, matching
            // the z-order convention `ph_gauge` already relies on for its needle.
            glass.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                    border_radius: BorderRadius {
                        top_left: px(inner_top_radius),
                        top_right: px(inner_top_radius),
                        bottom_left: px(inner_bottom_radius),
                        bottom_right: px(inner_bottom_radius),
                    },
                    ..default()
                },
                BackgroundColor(ERROR_TEXT.with_alpha(0.0)),
                BeakerOf(entity),
                BeakerHazardFlash,
            ));
        });
        if !show_reward {
            return;
        }
        // Hidden, not removed, until there is an order to read it against, so
        // the panel does not jump when one arrives.
        panel.spawn((
            // The book's chip, outlined and lettered in the tier's colour.
            Node {
                min_width: px(width),
                min_height: px(20),
                padding: UiRect::axes(px(6), px(3)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Medal::Refused.fill()),
            BorderColor::all(Medal::Refused.color()),
            Visibility::Hidden,
            Interaction::default(),
            TooltipSource::new("", ""),
            RewardBar(entity),
            children![(
                Text::new(""),
                TextFont::from_font_size(11.0),
                TextLayout::justify(Justify::Center),
                TextColor(Medal::Refused.color()),
                RewardBarText,
            )],
        ));
    });
}

/// Hover bubble on a machine's beaker: what is in it, if the local chemist
/// loaded it themselves (or it is a machine's own vessel, which the panel
/// already itemises).
pub(super) fn update_beaker_tips(
    db: Res<ChemDb>,
    local: Query<Entity, With<LocalPlayer>>,
    containers: Query<(&Container, Option<&crate::containers::LoadedBy>)>,
    buffers: Query<&Buffer>,
    mut glasses: Query<(&BeakerOf, &mut TooltipSource), With<BeakerGlow>>,
) {
    let viewer = local.iter().next();
    for (of, mut tip) in &mut glasses {
        let body = if let Ok((container, loaded)) = containers.get(of.0) {
            if container.solution.is_empty() {
                "Empty".to_string()
            } else {
                crate::inspection::container_description(
                    container,
                    crate::inspection::loaded_by(loaded, viewer).then_some(&*db),
                )
            }
        } else if let Ok(buffer) = buffers.get(of.0) {
            if buffer.0.is_empty() {
                "Empty".to_string()
            } else {
                crate::inspection::known_contents(&buffer.0, &db)
            }
        } else {
            continue;
        };
        if tip.body != body {
            tip.body = body;
        }
    }
}

/// Repaints every live [`beaker_preview`] from its container's current
/// state. Runs every frame, unconditionally, right after `sync_panel` in the
/// same `Update` chain - the same ordering `sync_thermostat_slider` already
/// documents: a widget spawned this frame is corrected before it is ever
/// drawn. Like `update_vitals_panel`/`sync_thermostat_slider`, this does not
/// gate on `Changed<Container>` - see the section banner above for why that
/// would be too coarse for this widget.
#[allow(clippy::too_many_arguments)]
pub(super) fn animate_beaker_previews(
    time: Res<Time>,
    db: Res<ChemDb>,
    containers: Query<&Container>,
    buffers: Query<&Buffer>,
    agitations: Query<&crate::machines::AgitationRun>,
    mut fill_masks: Query<
        (&BeakerOf, &BeakerFillMask, &mut Node),
        (
            With<BeakerFillMask>,
            Without<BeakerFill>,
            Without<BeakerBubble>,
            Without<BeakerHazardFlash>,
        ),
    >,
    mut fills: Query<
        (&BeakerOf, &mut BackgroundColor),
        (
            With<BeakerFill>,
            Without<BeakerFillMask>,
            Without<BeakerBubble>,
            Without<BeakerHazardFlash>,
        ),
    >,
    mut glows: Query<(&BeakerOf, &mut BoxShadow)>,
    mut hazards: Query<
        (&BeakerOf, &mut BackgroundColor),
        (With<BeakerHazardFlash>, Without<BeakerFill>),
    >,
    mut bubbles: Query<
        (&BeakerOf, &BeakerBubble, &mut Node, &mut BackgroundColor),
        (
            Without<BeakerFill>,
            Without<BeakerFillMask>,
            Without<BeakerHazardFlash>,
        ),
    >,
) {
    let t = time.elapsed_secs();
    let read = |entity| {
        containers
            .get(entity)
            .ok()
            .map(|c| Container {
                kind: c.kind,
                solution: c.solution.clone(),
            })
            .or_else(|| {
                buffers.get(entity).ok().map(|b| Container {
                    kind: ContainerKind::LargeBeaker,
                    solution: b.0.clone(),
                })
            })
    };

    for (of, mask, mut node) in &mut fill_masks {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let height = beaker_fill_height(fill, mask.inner_height);
        let wanted_height = px(if fill > 0.0 {
            height.max(mask.minimum_visible)
        } else {
            0.0
        });
        if node.height != wanted_height {
            node.height = wanted_height;
        }
    }

    for (of, mut background) in &mut fills {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let wanted_color = if fill > 0.0 {
            let [r, g, b] = container.solution.color(&db.reagents);
            Color::srgb(r, g, b)
        } else {
            Color::NONE
        };
        if background.0 != wanted_color {
            background.0 = wanted_color;
        }
    }

    for (of, mut shadow) in &mut glows {
        let Some(container) = read(of.0) else {
            continue;
        };
        let wanted = BoxShadow(vec![heat_glow(container.solution.temperature)]);
        if *shadow != wanted {
            *shadow = wanted;
        }
    }

    for (of, mut background) in &mut hazards {
        let Some(container) = read(of.0) else {
            continue;
        };
        let hazardous = solution_is_hazardous(&container.solution, &db.reactions);
        let alpha = if hazardous {
            let phase = (t * BEAKER_HAZARD_HZ * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            BEAKER_HAZARD_ALPHA_MIN + (BEAKER_HAZARD_ALPHA_MAX - BEAKER_HAZARD_ALPHA_MIN) * phase
        } else {
            0.0
        };
        let wanted = ERROR_TEXT.with_alpha(alpha);
        if background.0 != wanted {
            background.0 = wanted;
        }
    }

    for (of, bubble, mut node, mut background) in &mut bubbles {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let reacting = chem_sim::is_reacting(&container.solution, &db.reactions);
        let agitating = agitations.iter().any(|run| run.destination == of.0);
        let active = (reacting || agitating) && fill > 0.04;

        let phase = (t / BEAKER_BUBBLE_RISE_SECS + bubble.seed).fract();
        let fill_height = fill * bubble.inner_height;
        let bottom = phase * (fill_height - bubble.size).max(0.0);
        let wall_inset = beaker_wall_inset(bottom, bubble.bottom_radius);
        let wobble = (t * 3.0 + bubble.seed * std::f32::consts::TAU).sin() * 3.0;
        let column = 16.0 + bubble.seed * 68.0;
        let across = ((column + wobble) / 100.0).clamp(0.0, 1.0);
        let available_width = (bubble.inner_width - wall_inset * 2.0 - bubble.size).max(0.0);
        let left = wall_inset + across * available_width;

        node.bottom = px(bottom);
        node.left = px(left);

        let alpha = if active { 0.5 } else { 0.0 };
        let [r, g, b] = container.solution.color(&db.reagents);
        let lighten = |c: f32| c + (1.0 - c) * 0.6;
        let wanted = Color::srgba(lighten(r), lighten(g), lighten(b), alpha);
        if background.0 != wanted {
            background.0 = wanted;
        }
    }
}

pub(super) fn fill_fraction(container: &Container) -> f32 {
    let volume = container.solution.total_volume();
    if !volume.is_positive() {
        return 0.0;
    }
    (volume.as_f32() / container.solution.max_volume().as_f32()).clamp(0.0, 1.0)
}

/// Colour/blur/spread for the beaker's ambient-temperature glow: fully
/// transparent at `Kelvin::AMBIENT`, warming toward red/orange at
/// `TEMPERATURE_MAX` or cooling toward blue at `TEMPERATURE_MIN` - the same
/// domain the Reaction Chamber's thermostat slider already sweeps.
pub(super) fn heat_glow(temperature: Kelvin) -> ShadowStyle {
    let k = temperature.0;
    let ambient = Kelvin::AMBIENT.0;
    let (base, deviation) = if k >= ambient {
        (
            Color::srgb(0.95, 0.35, 0.15),
            ((k - ambient) / (TEMPERATURE_MAX - ambient)).clamp(0.0, 1.0),
        )
    } else {
        (
            Color::srgb(0.30, 0.55, 0.95),
            ((ambient - k) / (ambient - TEMPERATURE_MIN)).clamp(0.0, 1.0),
        )
    };
    ShadowStyle {
        color: base.with_alpha(deviation * 0.65),
        x_offset: px(0),
        y_offset: px(0),
        spread_radius: px(2.0 + deviation * 6.0),
        blur_radius: px(6.0 + deviation * 16.0),
    }
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------
