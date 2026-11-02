//! The vitals panel.

use super::*;

/// Reagents listed in the bloodstream readout before it starts summarising.
pub(super) const BLOOD_SLOTS: usize = 6;

/// Every piece of text in the vitals panel, tagged by what it says.
///
/// One marker with variants rather than five separate marker components: the
/// order queue needed a `Without<>` chain per marker to keep its queries
/// disjoint, and that grows quadratically. This panel writes all of its text
/// through a single query.
#[derive(Component, PartialEq)]
pub(super) enum VitalsText {
    Damage(DamageKind),
    Blood(usize),
    Status,
    Collapse,
}

/// The coloured fill inside a damage bar.
#[derive(Component)]
pub(super) struct DamageBar(pub(super) DamageKind);

/// A damage type's colour is the colour of the medicine that treats it, taken
/// straight from `chem.reagents.ron`.
///
/// Brute is bicaridine red, burn is dermaline orange, toxin is dylovene green,
/// oxygen is dexalin blue. A player who has made those four learns the mapping
/// from the bars without a word of tutorial text.
pub(super) fn damage_color(kind: DamageKind) -> Color {
    match kind {
        DamageKind::Brute => Color::srgb(0.85, 0.25, 0.25),
        DamageKind::Burn => Color::srgb(0.95, 0.62, 0.20),
        DamageKind::Toxin => Color::srgb(0.42, 0.70, 0.36),
        DamageKind::Oxygen => Color::srgb(0.40, 0.65, 0.95),
    }
}

/// Fixed slots, filled in each frame - the same pattern as the order queue and
/// for the same reason. Four bars that decay every tick would otherwise force a
/// full despawn-and-rebuild of the panel every frame.
#[derive(Component)]
pub(crate) struct VitalsPanel;

pub(super) fn spawn_vitals_panel(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(16),
                right: px(16),
                width: px(280),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(12)),
                row_gap: px(5),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.07, 0.09, 0.82)),
            VitalsPanel,
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(13.0),
                TextColor(Color::srgb(0.95, 0.45, 0.45)),
                VitalsText::Collapse,
            ));
            panel.spawn(label("CONDITION", 12.0, TEXT_DIM));

            for kind in DamageKind::ALL {
                panel.spawn(row()).with_children(|line| {
                    line.spawn((
                        Text::new(kind.label()),
                        TextFont::from_font_size(12.0),
                        TextColor(damage_color(kind)),
                        Node {
                            min_width: px(46),
                            ..default()
                        },
                    ));
                    // Track, with the fill as a child. The fill's width is the
                    // only thing the update touches.
                    line.spawn((
                        Node {
                            width: px(150),
                            height: px(9),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.16, 0.17, 0.20, 0.9)),
                        children![(
                            Node {
                                width: percent(0),
                                height: percent(100),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(damage_color(kind)),
                            DamageBar(kind),
                        )],
                    ));
                    line.spawn((
                        Text::new(""),
                        TextFont::from_font_size(12.0),
                        TextColor(TEXT_DIM),
                        VitalsText::Damage(kind),
                    ));
                });
            }

            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(12.0),
                TextColor(Color::srgb(0.80, 0.72, 0.95)),
                VitalsText::Status,
            ));
            panel.spawn(label("BLOODSTREAM", 12.0, TEXT_DIM));
            for index in 0..BLOOD_SLOTS {
                panel.spawn((
                    Text::new(""),
                    TextFont::from_font_size(13.0),
                    TextColor(TEXT),
                    VitalsText::Blood(index),
                ));
            }
        });
}

/// One bloodstream row: what it is, how much is left, and whether it is past
/// its overdose threshold.
///
/// Pure so the overdose wording can be tested without a running app.
pub(super) fn blood_line(db: &ChemDb, reagent: ReagentId, quantity: Units) -> (String, Color) {
    let definition = db.reagents.get(reagent);
    let overdosing = matches!(definition.overdose, Some(threshold) if quantity > threshold);
    let line = if overdosing {
        format!("{:<15}{:>7}  OD", definition.name, quantity.to_string())
    } else {
        format!("{:<15}{:>7}", definition.name, quantity.to_string())
    };

    let [r, g, b] = definition.color;
    let color = if overdosing {
        // The book's own warning colour, so an overdose reads the same
        // everywhere it appears.
        Color::srgb(0.90, 0.62, 0.45)
    } else {
        Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55)
    };
    (line, color)
}

pub(super) fn update_vitals_panel(
    db: Res<ChemDb>,
    me: Query<(&Body, &Bloodstream), With<LocalPlayer>>,
    mut bars: Query<(&DamageBar, &mut Node)>,
    mut texts: Query<(&VitalsText, &mut Text, &mut TextColor)>,
) {
    let Ok((body, blood)) = me.single() else {
        return;
    };
    let contents = blood.0.contents();

    for (bar, mut node) in &mut bars {
        let wanted = percent(body.0.fraction(bar.0) * 100.0);
        if node.width != wanted {
            node.width = wanted;
        }
    }

    let statuses: Vec<&str> = blood
        .0
        .active_statuses()
        .map(|(kind, _)| kind.label())
        .collect();

    for (slot, mut text, mut color) in &mut texts {
        let (line, wanted) = match slot {
            VitalsText::Damage(kind) => {
                let amount = body.0.damage.get(*kind);
                let line = if amount.is_positive() {
                    format!("{amount}")
                } else {
                    String::new()
                };
                (line, TEXT_DIM)
            }
            VitalsText::Blood(index) => match contents.get(*index) {
                // The last slot summarises the overflow rather than silently
                // hiding it - a chemist needs to know there is more in them
                // than the panel has room for.
                Some(_) if *index == BLOOD_SLOTS - 1 && contents.len() > BLOOD_SLOTS => (
                    format!("+{} more", contents.len() - (BLOOD_SLOTS - 1)),
                    TEXT_DIM,
                ),
                Some((reagent, quantity)) => blood_line(&db, *reagent, *quantity),
                None => (String::new(), TEXT),
            },
            VitalsText::Status => {
                let line = if statuses.is_empty() {
                    String::new()
                } else {
                    statuses.join(" · ")
                };
                (line, Color::srgb(0.80, 0.72, 0.95))
            }
            VitalsText::Collapse => {
                let line = if body.0.collapsed {
                    "COLLAPSED".to_string()
                } else {
                    String::new()
                };
                (line, Color::srgb(0.95, 0.45, 0.45))
            }
        };

        if text.0 != line {
            text.0 = line;
        }
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
}

// ---------------------------------------------------------------------------
// Radio feed
// ---------------------------------------------------------------------------
