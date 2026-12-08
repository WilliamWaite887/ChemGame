//! The Reaction Chamber panel: thermostat dial, pH gauge and forecast.

use super::*;

/// The reaction chamber's target-temperature dial.
///
/// Only one is ever alive: a client only ever has one panel open, unlike
/// `settings::Knob`, which has to tell several simultaneous sliders apart.
#[derive(Component)]
pub(crate) struct TempSlider;

/// The filled portion of [`TempSlider`], resized to match the live target.
#[derive(Component)]
pub(super) struct TempSliderFill;

/// The number printed above [`TempSlider`].
#[derive(Component)]
pub(super) struct TempSliderReadout;

/// The value a chemist is currently dragging the dial to, before the server
/// has echoed it back - so their own view never fights their own input
/// waiting on a round trip. `None` the rest of the time, when the track just
/// shows whatever `Thermostat.target` has replicated.
#[derive(Resource, Default)]
pub(super) struct ThermostatDrag(pub(super) Option<f32>);

pub(super) const TEMP_SLIDER_TRACK_HEIGHT: f32 = 18.0;

/// Where `kelvin` sits along the dial, as 0..=1.
pub(super) fn temp_fraction_of(kelvin: f32) -> f32 {
    ((kelvin - TEMPERATURE_MIN) / (TEMPERATURE_MAX - TEMPERATURE_MIN)).clamp(0.0, 1.0)
}

/// The temperature `fraction` of the way along the dial.
pub(super) fn temp_at_fraction(fraction: f32) -> f32 {
    TEMPERATURE_MIN + (TEMPERATURE_MAX - TEMPERATURE_MIN) * fraction.clamp(0.0, 1.0)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChamberForecast {
    pub(super) product: String,
    pub(super) target: String,
    pub(super) ph_target: Option<PhTarget>,
    pub(super) lines: Vec<String>,
    pub(super) ready: bool,
    pub(super) hazardous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PhTarget {
    pub(super) min: f32,
    pub(super) max: f32,
    pub(super) optimum: Option<f32>,
}

pub(super) fn reaction_is_hazardous(reaction: &chem_sim::Reaction, temperature: Kelvin) -> bool {
    reaction.effects.iter().any(|effect| {
        matches!(
            effect,
            chem_sim::ReactionEffect::Explosion(_)
                | chem_sim::ReactionEffect::ExplosionProfile { .. }
                | chem_sim::ReactionEffect::Pulse { .. }
                | chem_sim::ReactionEffect::PulseProfile { .. }
                | chem_sim::ReactionEffect::Emp(_)
                | chem_sim::ReactionEffect::EmpProfile { .. }
                | chem_sim::ReactionEffect::Electric(_)
                | chem_sim::ReactionEffect::ElectricProfile { .. }
        )
    }) || (reaction.is_overheated(temperature)
        && matches!(reaction.overheat, chem_sim::Overheat::Detonate { .. }))
}

/// Whether `solution` currently satisfies every gating condition
/// (`Reaction::max_scale`) of some reaction with a destructive effect - the
/// same "which reactions can run right now" test `chem_sim::is_reacting`
/// uses internally, widened past rated reactions so an instantaneous
/// hazardous reaction is still caught for the one tick before it resolves.
///
/// Deliberately not gated on `Knowledge`, unlike the REACTION MONITOR's
/// forecast (`represented_chamber_reactions`/`chamber_forecast`): this is a
/// physical read of the beaker, the same category of fact as
/// `Solution::color` or `chem_sim::is_reacting`, not a spoiler of the recipe
/// book - it names no product or recipe, only "something in here is
/// dangerous."
pub(super) fn solution_is_hazardous(
    solution: &chem_sim::Solution,
    reactions: &chem_sim::ReactionSet,
) -> bool {
    reactions.iter().any(|reaction| {
        reaction.max_scale(solution).is_some()
            && reaction_is_hazardous(reaction, solution.temperature)
    })
}

pub(super) fn chamber_target(reaction: &chem_sim::Reaction) -> String {
    let mut controls = Vec::new();
    match (reaction.min_temp, reaction.max_temp) {
        (Some(minimum), Some(maximum)) => {
            controls.push(format!("{:.0}–{:.0}K", minimum.0, maximum.0));
        }
        (Some(minimum), None) => controls.push(format!("≥{:.0}K", minimum.0)),
        (None, Some(maximum)) => controls.push(format!("≤{:.0}K", maximum.0)),
        (None, None) => {}
    }
    match (reaction.min_ph, reaction.max_ph) {
        (Some(minimum), Some(maximum)) => controls.push(format!("pH {minimum:.1}–{maximum:.1}")),
        (Some(minimum), None) => controls.push(format!("pH ≥{minimum:.1}")),
        (None, Some(maximum)) => controls.push(format!("pH ≤{maximum:.1}")),
        (None, None) => {}
    }
    if let Some(minimum) = reaction.min_purity {
        controls.push(format!("≥{:.0}% pure", minimum * 100.0));
    }
    if controls.is_empty() {
        "ambient".to_string()
    } else {
        controls.join("  ·  ")
    }
}

pub(super) fn ph_target(reaction: &chem_sim::Reaction) -> Option<PhTarget> {
    (reaction.min_ph.is_some() || reaction.max_ph.is_some()).then_some(PhTarget {
        min: reaction.min_ph.unwrap_or(0.0),
        max: reaction.max_ph.unwrap_or(14.0),
        optimum: reaction.optimal_ph,
    })
}

pub(super) fn represented_chamber_reactions<'a>(
    db: &'a ChemDb,
    knowledge: &Knowledge,
    solution: &chem_sim::Solution,
) -> Vec<&'a chem_sim::Reaction> {
    let mut candidates: Vec<_> = db
        .reactions
        .iter()
        .filter(|reaction| {
            reaction.process.is_ambient()
                && knowledge.is_known(reaction.id)
                && reaction
                    .reactants
                    .iter()
                    .all(|(reagent, _)| solution.volume_of(*reagent).is_positive())
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| product_name(db, a.id).cmp(&product_name(db, b.id)))
    });
    candidates
}

pub(super) fn highest_priority<'a>(
    reactions: &[&'a chem_sim::Reaction],
) -> Option<&'a chem_sim::Reaction> {
    reactions.iter().copied().fold(None, |selected, reaction| {
        Some(match selected {
            Some(current) if current.priority >= reaction.priority => current,
            _ => reaction,
        })
    })
}

/// The best known ambient method represented by the loaded ingredients.
/// Locked methods remain absent: feedback helps execute earned knowledge
/// without disclosing the recipe book.
pub(super) fn chamber_forecast(
    db: &ChemDb,
    knowledge: &Knowledge,
    solution: &chem_sim::Solution,
) -> Option<ChamberForecast> {
    let ingredients_present = |reaction: &chem_sim::Reaction| {
        reaction.process.is_ambient()
            && reaction
                .reactants
                .iter()
                .all(|(reagent, _)| solution.volume_of(*reagent).is_positive())
    };
    let candidates: Vec<&chem_sim::Reaction> =
        represented_chamber_reactions(db, knowledge, solution)
            .into_iter()
            .filter(|reaction| ingredients_present(reaction))
            .collect();
    let active: Vec<&chem_sim::Reaction> = candidates
        .iter()
        .copied()
        .filter(|reaction| reaction.max_scale(solution).is_some())
        .collect();
    let reaction = highest_priority(&active).or_else(|| highest_priority(&candidates))?;
    let ready = reaction.max_scale(solution).is_some();
    let mut lines = Vec::new();
    let temperature = solution.temperature;

    if let Some(minimum) = reaction.min_temp {
        if temperature < minimum {
            lines.push(format!(
                "Temperature low: {temperature}; heat to at least {minimum}."
            ));
        }
    }
    if let Some(maximum) = reaction.max_temp {
        if temperature > maximum {
            lines.push(format!(
                "Temperature high: {temperature}; cool to {maximum} or below."
            ));
        }
    }
    let ph = solution.ph();
    match (reaction.min_ph, reaction.max_ph) {
        (Some(minimum), _) if ph < minimum => lines.push(format!(
            "pH too acidic: {ph:.1}; add basic buffer to reach {minimum:.1} or above."
        )),
        (_, Some(maximum)) if ph > maximum => lines.push(format!(
            "pH too alkaline: {ph:.1}; add acidic buffer to reach {maximum:.1} or below."
        )),
        _ if reaction.min_ph.is_some() || reaction.max_ph.is_some() => lines.push(format!(
            "pH {ph:.1} is inside the operating range{}.",
            reaction
                .optimal_ph
                .map(|optimum| format!("; optimum {optimum:.1}"))
                .unwrap_or_default()
        )),
        _ => {}
    }
    let purity = solution.average_purity();
    if let Some(minimum) = reaction.min_purity {
        if purity < minimum {
            lines.push(format!(
                "Input purity too low: {:.0}%; requires {:.0}%.",
                purity * 100.0,
                minimum * 100.0
            ));
        } else {
            lines.push(format!(
                "Input purity {:.0}% meets the {:.0}% minimum.",
                purity * 100.0,
                minimum * 100.0
            ));
        }
    }
    for higher in candidates
        .iter()
        .copied()
        .filter(|other| other.priority > reaction.priority)
    {
        let missing: Vec<&str> = higher
            .catalysts
            .iter()
            .filter(|(reagent, amount)| !solution.contains_at_least(*reagent, *amount))
            .map(|(reagent, _)| db.reagents.get(*reagent).name.as_str())
            .collect();
        if !missing.is_empty() {
            lines.push(format!(
                "Safer {} route blocked: missing {}.",
                product_name(db, higher.id),
                missing.join(", ")
            ));
        }
    }
    if ready {
        let rate = reaction
            .step_limit(1.0, temperature)
            .map(|amount| format!("approximately {amount}/s"))
            .unwrap_or_else(|| "instant once conditions are met".to_string());
        lines.push(format!(
            "Process ready: {rate}; predicted output purity {:.0}%.",
            reaction.product_purity(solution) * 100.0
        ));
    }
    if reaction.is_overheated(temperature) {
        lines.push("DANGER: batch is beyond its authored overheat threshold.".to_string());
    }
    let hazardous = reaction_is_hazardous(reaction, temperature);
    if hazardous {
        lines.push("DANGER: this method releases explosive energy.".to_string());
    }

    Some(ChamberForecast {
        product: product_name(db, reaction.id),
        target: chamber_target(reaction),
        ph_target: ph_target(reaction),
        lines,
        ready,
        hazardous,
    })
}

pub(super) fn ph_fraction(ph: f32) -> f32 {
    (ph / 14.0).clamp(0.0, 1.0)
}

/// Keeps a fixed-width marker visible at both clipped ends of the pH track.
pub(super) fn ph_marker_percent(ph: f32) -> f32 {
    1.0 + ph_fraction(ph) * 98.0
}

/// The acidic/basic buffer pair shared by every machine that offers one.
pub(super) fn ph_buffer_buttons(parent: &mut ChildSpawnerCommands, slot: MachineSlot) {
    parent.spawn(row()).with_children(|buttons| {
        buttons.spawn(styled_button(
            "Acidic buffer -1 pH",
            PanelAction::AdjustPh(slot, true),
            ButtonTone::Utility,
        ));
        buttons.spawn(styled_button(
            "Basic buffer +1 pH",
            PanelAction::AdjustPh(slot, false),
            ButtonTone::Utility,
        ));
    });
}

pub(super) fn buffer_guidance(forecast: Option<&ChamberForecast>, ph: f32) -> String {
    if let Some(line) = forecast.and_then(|forecast| {
        forecast
            .lines
            .iter()
            .find(|line| line.contains("add acidic buffer") || line.contains("add basic buffer"))
    }) {
        return line.clone();
    }
    let Some(target) = forecast.and_then(|forecast| forecast.ph_target) else {
        return "Buffer: no adjustment indicated.".to_string();
    };
    let Some(optimum) = target.optimum else {
        return "Buffer: pH is inside the operating range.".to_string();
    };
    if ph > optimum + 0.05 {
        format!(
            "pH is usable; add acidic buffer toward the {optimum:.1} optimum for better purity."
        )
    } else if ph < optimum - 0.05 {
        format!("pH is usable; add basic buffer toward the {optimum:.1} optimum for better purity.")
    } else {
        format!("Buffer: pH is at the {optimum:.1} optimum.")
    }
}

pub(super) fn ph_gauge(section: &mut ChildSpawnerCommands, ph: f32, target: Option<PhTarget>) {
    section
        .spawn((
            Node {
                position_type: PositionType::Relative,
                width: percent(100),
                height: px(14),
                margin: UiRect::vertical(px(5)),
                border_radius: BorderRadius::all(px(7)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(Color::srgb(0.10, 0.11, 0.14)),
        ))
        .with_children(|track| {
            for (width, color) in [
                (43.0, Color::srgb(0.82, 0.30, 0.23)),
                (14.0, Color::srgb(0.30, 0.76, 0.39)),
                (43.0, Color::srgb(0.34, 0.38, 0.86)),
            ] {
                track.spawn((
                    Node {
                        width: percent(width),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(color),
                ));
            }
            if let Some(target) = target {
                track.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(ph_fraction(target.min) * 100.0),
                        width: percent((ph_fraction(target.max) - ph_fraction(target.min)) * 100.0),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.95, 0.97, 1.0, 0.34)),
                ));
                if let Some(optimum) = target.optimum {
                    track.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(ph_marker_percent(optimum)),
                            width: px(2),
                            height: percent(100),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(1.0, 1.0, 1.0)),
                    ));
                }
            }
            track.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(ph_marker_percent(ph)),
                    width: px(4),
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.06, 0.07, 0.09)),
            ));
        });
}

/// Reaction-chamber instrument panel. It exposes the actual process controls
/// and forecasts known methods without pretending the chamber owns buffer
/// reservoirs: buffers still have to be prepared and added as reagents.
pub(super) fn heater_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    thermostat: Option<&Thermostat>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    reacting: bool,
) {
    let thermostat = thermostat.copied().unwrap_or_default();
    let current = loaded.map(|container| container.solution.temperature);
    let forecast =
        loaded.and_then(|container| chamber_forecast(db, knowledge, &container.solution));

    panel
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                "PROCESS CONTROLS",
                12.0,
                section_title_color(MachineKind::ReactionChamber),
            ));
            header.spawn(styled_button(
                if thermostat.powered {
                    "● Chamber on"
                } else {
                    "○ Chamber off"
                },
                PanelAction::TogglePower,
                if thermostat.powered {
                    ButtonTone::ToggleOn
                } else {
                    ButtonTone::Utility
                },
            ));
        });

    panel
        .spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Row,
            column_gap: px(8),
            ..default()
        })
        .with_children(|controls| {
            controls
                .spawn((
                    Node {
                        flex_basis: percent(0),
                        flex_grow: 1.15,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(SECTION_BG),
                ))
                .with_children(|thermal| {
                    thermal.spawn(label("THERMAL CONTROL", 13.0, section_title_color(MachineKind::ReactionChamber)));
                    thermal
                        .spawn(Node {
                            width: percent(100),
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::End,
                            ..default()
                        })
                        .with_children(|readout| {
                            readout.spawn(label(
                                current
                                    .map(|value| format!("Reading  {:.0} K", value.0))
                                    .unwrap_or_else(|| "Reading  - K".to_string()),
                                15.0,
                                Color::srgb(0.66, 0.78, 0.92),
                            ));
                            readout.spawn((
                                Text::new(format!("Target  {:.0} K", thermostat.target.0)),
                                TextFont::from_font_size(14.0),
                                TextColor(Color::srgb(0.52, 0.75, 0.96)),
                                TempSliderReadout,
                            ));
                        });

                    thermal
                        .spawn((
                            Button,
                            Node {
                                position_type: PositionType::Relative,
                                width: percent(100),
                                height: px(TEMP_SLIDER_TRACK_HEIGHT),
                                margin: UiRect::vertical(px(8)),
                                border_radius: BorderRadius::all(
                                    px(TEMP_SLIDER_TRACK_HEIGHT / 2.0),
                                ),
                                ..default()
                            },
                            BackgroundColor(Color::srgb(0.08, 0.09, 0.12)),
                            TempSlider,
                            ButtonTone::Choice,
                            crate::settings::NavigableSlider,
                            PreserveButtonBackground,
                        ))
                        .with_children(|track| {
                            track.spawn((
                                Node {
                                    width: percent(temp_fraction_of(thermostat.target.0) * 100.0),
                                    height: percent(100),
                                    border_radius: BorderRadius::all(px(
                                        TEMP_SLIDER_TRACK_HEIGHT / 2.0
                                    )),
                                    ..default()
                                },
                                BackgroundColor(BUTTON_ACTIVE),
                                TempSliderFill,
                            ));
                        });
                    thermal.spawn(label(
                        format!("{TEMPERATURE_MIN:.0} K                                    {TEMPERATURE_MAX:.0} K"),
                        12.0,
                        TEXT_DIM,
                    ));
                });

            controls
                .spawn((
                    Node {
                        flex_basis: percent(0),
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(SECTION_BG),
                ))
                .with_children(|quality| {
                    quality.spawn(label("SOLUTION CONTROL", 13.0, section_title_color(MachineKind::ReactionChamber)));
                    if let Some(container) = loaded {
                        let ph = container.solution.ph();
                        quality.spawn(label(
                            format!(
                                "pH  {:.2}       purity  {:.0}%",
                                ph,
                                container.solution.average_purity() * 100.0
                            ),
                            15.0,
                            TEXT,
                        ));
                        ph_gauge(quality, ph, forecast.as_ref().and_then(|f| f.ph_target));
                        let guidance = buffer_guidance(forecast.as_ref(), ph);
                        quality.spawn(label(guidance, 13.0, TEXT_DIM));
                        ph_buffer_buttons(quality, MachineSlot::A);
                    } else {
                        quality.spawn(label("pH  -       purity  -", 15.0, TEXT_DIM));
                        ph_gauge(quality, 7.0, None);
                    }
                });
        });

    panel.spawn(label(
        "REACTION MONITOR",
        13.0,
        section_title_color(MachineKind::ReactionChamber),
    ));
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(14)),
                row_gap: px(12),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|monitor| match loaded {
            Some(container) => {
                let represented = represented_chamber_reactions(db, knowledge, &container.solution);
                if represented.is_empty() {
                    monitor.spawn(label(
                        "No known ambient method is represented by this sample.",
                        14.0,
                        TEXT_SECONDARY,
                    ));
                }
                for reaction in represented.into_iter().take(3) {
                    let ready = reaction.max_scale(&container.solution).is_some();
                    let hazardous = reaction_is_hazardous(reaction, container.solution.temperature);
                    let tone = if hazardous {
                        Color::srgb(1.0, 0.68, 0.54)
                    } else if ready {
                        GOOD_TEXT
                    } else {
                        Color::srgb(1.0, 0.78, 0.42)
                    };
                    monitor
                        .spawn(Node {
                            width: percent(100),
                            flex_direction: FlexDirection::Column,
                            row_gap: px(7),
                            ..default()
                        })
                        .with_children(|method| {
                            method
                                .spawn(Node {
                                    width: percent(100),
                                    flex_wrap: FlexWrap::Wrap,
                                    align_items: AlignItems::Center,
                                    column_gap: px(12),
                                    row_gap: px(6),
                                    ..default()
                                })
                                .with_children(|header| {
                                    header.spawn(label(product_name(db, reaction.id), 17.0, TEXT));
                                    header
                                        .spawn((
                                            Node {
                                                padding: UiRect::axes(px(8), px(4)),
                                                border_radius: BorderRadius::all(px(4)),
                                                ..default()
                                            },
                                            BackgroundColor(tone.with_alpha(0.10)),
                                        ))
                                        .with_children(|status| {
                                            status.spawn(label(
                                                if hazardous {
                                                    "HAZARD"
                                                } else if ready {
                                                    "READY"
                                                } else {
                                                    "BLOCKED"
                                                },
                                                12.0,
                                                tone,
                                            ));
                                        });
                                });
                            method.spawn(label(chamber_target(reaction), 14.0, TEXT_SECONDARY));
                        });
                }
                if let Some(forecast) = &forecast {
                    monitor.spawn(accent_rule(
                        machine_accent(MachineKind::ReactionChamber).with_alpha(0.35),
                    ));
                    monitor
                        .spawn(label(
                            format!("NEXT STEP  /  {}", forecast.product),
                            13.0,
                            section_title_color(MachineKind::ReactionChamber),
                        ))
                        .insert(TooltipSource::new(
                            &forecast.product,
                            format!(
                                "{}  |  {}",
                                if forecast.hazardous {
                                    "Hazardous method"
                                } else if forecast.ready {
                                    "Conditions ready"
                                } else {
                                    "Conditions blocked"
                                },
                                forecast.target,
                            ),
                        ));
                    for line in forecast.lines.iter().take(3) {
                        let danger = line.starts_with("DANGER:");
                        monitor
                            .spawn((
                                Node {
                                    width: percent(100),
                                    align_items: AlignItems::Start,
                                    column_gap: px(9),
                                    ..default()
                                },
                                BackgroundColor(Color::NONE),
                            ))
                            .with_children(|guidance| {
                                guidance.spawn((
                                    Node {
                                        width: px(4),
                                        height: px(4),
                                        margin: UiRect::top(px(7)),
                                        flex_shrink: 0.0,
                                        ..default()
                                    },
                                    BackgroundColor(if danger {
                                        Color::srgb(1.0, 0.68, 0.54)
                                    } else {
                                        machine_accent(MachineKind::ReactionChamber)
                                    }),
                                ));
                                guidance.spawn((
                                    label(
                                        line,
                                        14.0,
                                        if danger {
                                            Color::srgb(1.0, 0.68, 0.54)
                                        } else {
                                            TEXT
                                        },
                                    ),
                                    Node {
                                        flex_grow: 1.0,
                                        flex_basis: px(0),
                                        flex_shrink: 1.0,
                                        min_width: px(0),
                                        ..default()
                                    },
                                ));
                            });
                    }
                }
            }
            None => {
                monitor.spawn(label("No sample loaded", 14.0, TEXT_SECONDARY));
            }
        });

    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            section.spawn(row()).with_children(|preview_row| {
                beaker_preview(preview_row, container_entity);
                preview_row
                    .spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                        flex_grow: 1.0,
                        ..default()
                    })
                    .with_children(|beaker| {
                        beaker
                            .spawn(Node {
                                width: percent(100),
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                ..default()
                            })
                            .with_children(|header| {
                                header.spawn(label(
                                    loaded
                                        .map(|container| {
                                            format!(
                                                "BEAKER   {} / {}",
                                                container.solution.total_volume(),
                                                container.kind.capacity()
                                            )
                                        })
                                        .unwrap_or_else(|| "BEAKER   - / -".to_string()),
                                    13.0,
                                    TEXT,
                                ));
                                header.spawn(styled_button(
                                    "Eject",
                                    PanelAction::Eject(MachineSlot::A),
                                    ButtonTone::Utility,
                                ));
                            });
                        if let Some(container) = loaded {
                            if container.solution.is_empty() {
                                beaker.spawn(label("Empty.", 12.0, TEXT_DIM));
                            } else {
                                beaker.spawn(wrap_row()).with_children(|contents| {
                                    for (reagent, amount) in container.solution.iter() {
                                        contents.spawn(label(
                                            format!(
                                                "{amount} {}   ",
                                                db.reagents.get(reagent).name
                                            ),
                                            11.0,
                                            TEXT_DIM,
                                        ));
                                    }
                                });
                            }
                        } else {
                            beaker.spawn(label("No beaker loaded", 12.0, TEXT_DIM));
                        }
                        if reacting {
                            beaker.spawn(label("◌ Reaction in progress", 13.0, GOOD_TEXT));
                        }
                    });
            });
        });
}

/// Drags the reaction chamber's dial while the mouse is held on it.
///
/// The same shape as `settings::drag_sliders`, but scoped to a specific
/// machine over the network rather than a local resource: dragging writes
/// `SetTargetTemperature` requests, and the server - not this system - is
/// what actually moves `Thermostat.target`. Only one [`TempSlider`] is ever
/// alive at once, so unlike `drag_sliders` this never has to work out *which*
/// track a press landed on.
pub(super) fn drag_thermostat_slider(
    mouse: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window>,
    track: Query<(&Interaction, &ComputedNode, &UiGlobalTransform), With<TempSlider>>,
    modes: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    mut held: Local<Option<(Entity, u64)>>,
    mut drag: ResMut<ThermostatDrag>,
    mut set_target: MessageWriter<SetTargetTemperature>,
) {
    if !mouse.pressed(MouseButton::Left) {
        *held = None;
        drag.0 = None;
        return;
    }
    let Ok((interaction, node, transform)) = track.single() else {
        // No slider on screen - the panel is closed, or showing a different
        // machine - so there is nothing to drag and nothing to keep held.
        *held = None;
        drag.0 = None;
        return;
    };
    let Some((actor, InteractionMode::UsingMachine(machine))) = modes.iter().next() else {
        *held = None;
        drag.0 = None;
        return;
    };
    let machine = *machine;
    let Some(turn) = machines
        .get(machine)
        .ok()
        .and_then(|machine| machine.operator_turn(actor))
    else {
        *held = None;
        drag.0 = None;
        return;
    };
    if mouse.just_pressed(MouseButton::Left) && *interaction != Interaction::None {
        *held = Some((machine, turn));
    }
    if *held != Some((machine, turn)) {
        *held = None;
        drag.0 = None;
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let Some(local) = node.normalize_point(*transform, cursor * window.scale_factor()) else {
        return;
    };
    let value = temp_at_fraction(local.x + 0.5);
    if drag.0 != Some(value) {
        drag.0 = Some(value);
        set_target.write(SetTargetTemperature {
            machine,
            turn,
            target: Kelvin(value),
        });
    }
}

/// Keeps the dial's fill and printed value on the live target.
pub(super) fn step_thermostat_slider(
    mut adjustments: MessageReader<crate::settings::AdjustFocusedSlider>,
    tracks: Query<(), With<TempSlider>>,
    modes: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    thermostats: Query<&Thermostat>,
    mut target: MessageWriter<SetTargetTemperature>,
) {
    let Some((actor, InteractionMode::UsingMachine(machine))) = modes.iter().next() else {
        adjustments.clear();
        return;
    };
    let machine = *machine;
    let Some(turn) = machines
        .get(machine)
        .ok()
        .and_then(|machine| machine.operator_turn(actor))
    else {
        adjustments.clear();
        return;
    };
    let Ok(thermostat) = thermostats.get(machine) else {
        adjustments.clear();
        return;
    };
    for adjustment in adjustments.read() {
        if tracks.contains(adjustment.entity) {
            target.write(SetTargetTemperature {
                machine,
                turn,
                target: Kelvin(
                    (thermostat.target.0 + adjustment.direction.signum() * 5.0)
                        .clamp(TEMPERATURE_MIN, TEMPERATURE_MAX),
                ),
            });
        }
    }
}

/// Keeps the dial's fill and printed value on the live target.
///
/// Reads the locally-held drag value first, so the dragging chemist's own
/// view never fights their own input while it waits on a round trip to the
/// server; falls back to the replicated `Thermostat.target` otherwise, which
/// is what draws it correctly the instant the panel opens, before any drag
/// has happened at all.
pub(super) fn sync_thermostat_slider(
    drag: Res<ThermostatDrag>,
    thermostats: Query<&Thermostat>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut fills: Query<&mut Node, With<TempSliderFill>>,
    mut readouts: Query<&mut Text, With<TempSliderReadout>>,
) {
    let value = match drag.0 {
        Some(value) => Some(value),
        None => match modes.iter().next().copied() {
            Some(InteractionMode::UsingMachine(machine)) => thermostats
                .get(machine)
                .ok()
                .map(|thermostat| thermostat.target.0),
            _ => None,
        },
    };
    let Some(value) = value else {
        return;
    };
    for mut node in &mut fills {
        node.width = percent(temp_fraction_of(value) * 100.0);
    }
    for mut text in &mut readouts {
        let wanted = format!("{value:.0}K");
        if text.0 != wanted {
            text.0 = wanted;
        }
    }
}
