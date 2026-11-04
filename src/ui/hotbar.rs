//! The hand hotbar.

use super::*;

#[derive(Component)]
pub(super) struct HotbarCell(pub(super) Hand);

#[derive(Component)]
pub(super) enum HotbarText {
    Side(Hand),
    Key(Hand),
    Name(Hand),
    Amount(Hand),
}

/// A hotbar cell's [`slot_glass`], shown only while the hand holds glassware.
#[derive(Component)]
pub(super) struct HotbarGlass(pub(super) Hand);

/// The liquid inside a [`HotbarGlass`].
#[derive(Component)]
pub(super) struct HotbarFill(pub(super) Hand);

/// A hotbar cell's glyph, for anything in the hand that is not glassware.
#[derive(Component)]
pub(super) struct HotbarGlyph(pub(super) Hand);

/// The keycap-and-verb inspect hint, shown only on the active, occupied hand.
#[derive(Component)]
pub(super) struct HotbarHint(pub(super) Hand);

/// Gold for "the hand the next click acts with": the hotbar's active border,
/// and the hand captions in a machine panel's carried row, so the two read as
/// the same pair of hands.
pub(super) const HAND_ACCENT: Color = Color::srgb(0.92, 0.80, 0.42);
pub(super) const HOTBAR_EMPTY: Color = Color::srgba(0.045, 0.055, 0.075, 0.92);
pub(super) const HOTBAR_HOLDING: Color = Color::srgba(0.09, 0.11, 0.145, 0.96);
pub(super) const HOTBAR_EDGE: Color = Color::srgba(0.30, 0.36, 0.43, 0.55);

/// Characters of item name a 120px hotbar cell shows whole at 11pt.
pub(super) const HOTBAR_NAME_CHARS: usize = 16;
pub(super) const SLOT_GLASS_WIDTH: f32 = 22.0;
pub(super) const SLOT_GLASS_HEIGHT: f32 = 28.0;
pub(super) const SLOT_GLYPH_SIZE: f32 = 26.0;
/// The icon row's height, kept whether or not it holds anything so an empty
/// slot's name sits where a full one's does.
pub(super) const SLOT_ICON_ROW: f32 = 30.0;

/// A solution's colour and how full its vessel is, quantised so a carried item
/// can sit in the `Eq` panel signature without rebuilding the panel every frame
/// over a float that moved in the fourth decimal place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Liquid {
    pub(super) rgb: [u8; 3],
    pub(super) percent: u8,
}

impl Liquid {
    pub(super) fn of(container: &Container, db: &ChemDb) -> Option<Self> {
        let fill = fill_fraction(container);
        if fill <= 0.0 {
            return None;
        }
        let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        let [r, g, b] = container.solution.color(&db.reagents);
        Some(Self {
            rgb: [byte(r), byte(g), byte(b)],
            // A drop still shows: 0% would read as empty.
            percent: (fill * 100.0).round().max(1.0) as u8,
        })
    }

    pub(super) fn color(self) -> Color {
        let [r, g, b] = self.rgb;
        Color::srgb_u8(r, g, b)
    }
}

/// What a slot draws for the thing in it, the way an inventory game does:
/// glassware as a little beaker holding its own liquid, everything else as its
/// glyph from the book's icon set.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ItemIcon {
    Glass,
    Glyph(BookIcon),
}

impl ItemIcon {
    pub(super) fn of(container: Option<&Container>) -> Self {
        let Some(container) = container else {
            // ponytail: one generic glyph for every non-container item; give
            // `Interactable` an icon when wrenches and crops need telling apart.
            return Self::Glyph(BookIcon::Utility);
        };
        Self::Glyph(match container.kind {
            // A bottle borrows the beaker's silhouette; it is the same idea.
            ContainerKind::Beaker
            | ContainerKind::LargeBeaker
            | ContainerKind::Bottle
            | ContainerKind::BulkContainer
            | ContainerKind::StockTank => return Self::Glass,
            ContainerKind::Syringe | ContainerKind::SyringeGun => BookIcon::Inject,
            ContainerKind::Pill => BookIcon::Ingest,
            ContainerKind::Patch => BookIcon::Patch,
            ContainerKind::SprayBottle
            | ContainerKind::PressureSprayer
            | ContainerKind::WaterGun
            | ContainerKind::ChemicalJet => BookIcon::Spray,
            ContainerKind::SmokeProjector => BookIcon::Smoke,
            ContainerKind::ChemicalCharge5
            | ContainerKind::ChemicalCharge10
            | ContainerKind::ChemicalCharge20 => BookIcon::Explosive,
            ContainerKind::PhPaper
            | ContainerKind::PhPaperStrongAcid
            | ContainerKind::PhPaperAcid
            | ContainerKind::PhPaperNeutral
            | ContainerKind::PhPaperBase
            | ContainerKind::PhPaperStrongBase => BookIcon::Ph,
            ContainerKind::Mop => BookIcon::Clean,
        })
    }
}

/// A glyph takes the colour of what it holds, lifted toward `TEXT` so a dark
/// liquid's syringe still shows on a dark cell.
pub(super) fn glyph_tint(liquid: Option<Liquid>) -> Color {
    liquid.map_or(TEXT_SECONDARY, |liquid| liquid.color().mix(&TEXT, 0.3))
}

/// The machine panel's beaker in miniature: same glass, same rounded foot,
/// same opaque liquid. Its one child is a [`slot_fill`].
pub(super) fn slot_glass() -> impl Bundle {
    (
        Node {
            width: px(SLOT_GLASS_WIDTH),
            height: px(SLOT_GLASS_HEIGHT),
            flex_shrink: 0.0,
            border: UiRect::all(px(2)),
            border_radius: BorderRadius {
                top_left: px(3),
                top_right: px(3),
                bottom_left: px(8),
                bottom_right: px(8),
            },
            overflow: Overflow::clip(),
            ..default()
        },
        BackgroundColor(Color::srgba(0.09, 0.10, 0.13, 0.65)),
        BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.28)),
        Pickable::IGNORE,
    )
}

/// Height, colour and surface line of a [`slot_fill`].
pub(super) fn slot_fill_paint(liquid: Option<Liquid>) -> (Val, Color, Color) {
    match liquid {
        Some(liquid) => {
            let color = liquid.color();
            (
                percent(liquid.percent),
                color,
                color.mix(&Color::WHITE, 0.35),
            )
        }
        None => (percent(0), Color::NONE, Color::NONE),
    }
}

pub(super) fn slot_fill(liquid: Option<Liquid>) -> impl Bundle {
    let (height, color, surface) = slot_fill_paint(liquid);
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            right: px(0),
            bottom: px(0),
            height,
            border: UiRect::top(px(1)),
            border_radius: BorderRadius::bottom(px(6)),
            ..default()
        },
        BackgroundColor(color),
        BorderColor::all(surface),
        Pickable::IGNORE,
    )
}

/// `text` made font-safe and cut to `max` characters, for a centred name under
/// a slot icon: centred text wider than its cell clips at both ends. Cut with
/// "..." because the UI font has no "…" - and after `font_safe_text`, so the
/// count is of what is actually drawn.
pub(super) fn clip_chars(text: String, max: usize) -> String {
    let text = font_safe_text(text);
    if text.chars().count() <= max {
        return text;
    }
    let mut cut: String = text.chars().take(max.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

/// Everything a hotbar cell needs off the thing in the slot: what kind of
/// glassware it is, what a non-container item calls itself, and whatever the
/// player wrote on it.
pub(super) type HotbarItems<'w, 's> = Query<
    'w,
    's,
    (
        &'static InventorySlot,
        Option<&'static Container>,
        Option<&'static Interactable>,
        Option<&'static crate::labels::Label>,
    ),
>;

/// A cell is 120px wide and its name does not wrap, so anything much over
/// eleven characters is cut off mid-word. These are the kinds whose full
/// `label()` is too long; everything else already fits.
pub(super) fn hotbar_container_name(kind: ContainerKind) -> &'static str {
    match kind {
        ContainerKind::ChemicalCharge5 => "Charge 5s",
        ContainerKind::ChemicalCharge10 => "Charge 10s",
        ContainerKind::ChemicalCharge20 => "Charge 20s",
        ContainerKind::PhPaper
        | ContainerKind::PhPaperStrongAcid
        | ContainerKind::PhPaperAcid
        | ContainerKind::PhPaperNeutral
        | ContainerKind::PhPaperBase
        | ContainerKind::PhPaperStrongBase => "pH Paper",
        ContainerKind::SmokeProjector => "Smoke Proj.",
        ContainerKind::LargeBeaker => "Lg. Beaker",
        ContainerKind::BulkContainer => "Bulk",
        ContainerKind::PressureSprayer => "Press. Spr.",
        ContainerKind::ChemicalJet => "Chem. Jet",
        ContainerKind::SprayBottle => "Spray Btl.",
        ContainerKind::Patch => "Patch",
        _ => kind.label(),
    }
}

/// How much of a label a hotbar cell can show.
///
/// `labels::MAX_LABEL` (28) is sized for a bottle read at the counter, not for
/// a slot this narrow. Cut short rather than wrapped, because the cell also
/// has to hold a key number and a volume, and a name that reflows would move
/// both of them.
pub(super) const HOTBAR_LABEL_CHARS: usize = 13;

pub(super) fn hotbar_label(marked: &crate::labels::Label) -> String {
    let text = marked.0.trim();
    if text.chars().count() <= HOTBAR_LABEL_CHARS {
        return format!("\"{text}\"");
    }
    let cut: String = text.chars().take(HOTBAR_LABEL_CHARS).collect();
    format!("\"{cut}…\"")
}

/// The short name a carried item shows in a hotbar cell or pack wheel wedge.
/// The label wins over the kind: four identical beakers otherwise all read
/// "Beaker", and telling them apart means opening each one.
pub(crate) fn carried_item_name(
    container: Option<&Container>,
    interactable: Option<&Interactable>,
    label: Option<&crate::labels::Label>,
) -> String {
    match (container, interactable, label) {
        (_, _, Some(marked)) if !marked.0.trim().is_empty() => hotbar_label(marked),
        (Some(container), _, _) => hotbar_container_name(container.kind).to_string(),
        (None, Some(interactable), _) => interactable.label.clone(),
        _ => "Item".to_string(),
    }
}

pub(super) fn spawn_hotbar(mut commands: Commands, icons: Res<BookIconAssets>) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(18),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(20),
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    padding: UiRect::all(px(5)),
                    column_gap: px(5),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    ..default()
                },
                BackgroundColor(PANEL_BG.with_alpha(0.86)),
                BorderColor::all(HOTBAR_EDGE.with_alpha(0.35)),
                BoxShadow(vec![ShadowStyle {
                    color: Color::BLACK.with_alpha(0.45),
                    x_offset: px(0),
                    y_offset: px(6),
                    spread_radius: px(0),
                    blur_radius: px(16),
                }]),
            ))
            .with_children(|bar| {
                for slot in Hand::ALL {
                    bar.spawn((
                        Node {
                            width: px(120),
                            height: px(84),
                            flex_direction: FlexDirection::Column,
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::Center,
                            padding: UiRect::all(px(5)),
                            border: UiRect::all(px(2)),
                            border_radius: BorderRadius::all(px(6)),
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        BackgroundColor(HOTBAR_EMPTY),
                        BorderColor::all(HOTBAR_EDGE),
                        BoxShadow::default(),
                        HotbarCell(slot),
                    ))
                    .with_children(|cell| {
                        cell.spawn(Node {
                            width: percent(100),
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::Center,
                            ..default()
                        })
                        .with_children(|header| {
                            header.spawn((
                                Text::new(match slot {
                                    Hand::Left => "L",
                                    Hand::Right => "R",
                                }),
                                TextFont::from_font_size(12.0),
                                TextColor(TEXT_DIM),
                                HotbarText::Side(slot),
                            ));
                            header
                                .spawn((
                                    Node {
                                        align_items: AlignItems::Center,
                                        column_gap: px(3),
                                        ..default()
                                    },
                                    Visibility::Hidden,
                                    HotbarHint(slot),
                                ))
                                .with_children(|hint| {
                                    hint.spawn((
                                        Node {
                                            padding: UiRect::axes(px(4), px(0)),
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(3)),
                                            ..default()
                                        },
                                        BackgroundColor(HAND_ACCENT.with_alpha(0.10)),
                                        BorderColor::all(HAND_ACCENT.with_alpha(0.55)),
                                        children![(
                                            Text::new(""),
                                            TextFont::from_font_size(10.0),
                                            TextColor(HAND_ACCENT),
                                            HotbarText::Key(slot),
                                        )],
                                    ));
                                    hint.spawn((
                                        Text::new("inspect"),
                                        TextFont::from_font_size(10.0),
                                        TextColor(TEXT_DIM),
                                    ));
                                });
                        });
                        // The item itself, with its volume in the corner the
                        // way an inventory game puts a stack count.
                        cell.spawn(Node {
                            width: percent(100),
                            height: px(SLOT_ICON_ROW),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::End,
                            ..default()
                        })
                        .with_children(|icon| {
                            icon.spawn((slot_glass(), HotbarGlass(slot)))
                                .with_children(|glass| {
                                    glass.spawn((slot_fill(None), HotbarFill(slot)));
                                });
                            icon.spawn((
                                icon_image(
                                    &icons,
                                    BookIcon::Utility,
                                    SLOT_GLYPH_SIZE,
                                    TEXT_SECONDARY,
                                ),
                                HotbarGlyph(slot),
                            ));
                            icon.spawn((
                                Text::new(""),
                                TextFont::from_font_size(10.0),
                                TextColor(TEXT_SECONDARY),
                                Node {
                                    position_type: PositionType::Absolute,
                                    right: px(0),
                                    bottom: px(0),
                                    ..default()
                                },
                                HotbarText::Amount(slot),
                            ));
                        });
                        cell.spawn((
                            Text::new(""),
                            TextFont::from_font_size(11.0),
                            TextColor(TEXT),
                            // Fixed-height cell: a name that wrapped would push
                            // out through the bottom border. `clip_chars` keeps
                            // it inside the width instead.
                            TextLayout {
                                justify: Justify::Center,
                                linebreak: LineBreak::NoWrap,
                            },
                            HotbarText::Name(slot),
                        ));
                    });
                }
            });
        });
}

/// Two cues, deliberately kept separate: the **border** marks the active hand,
/// the **fill** marks a hand with something in it. Painting both with one
/// colour would make "holding" and "about to act with" indistinguishable, and
/// those are exactly the two things a chemist needs to tell apart at a glance.
/// The icon is a third: what is *in* the hand, glassware drawn holding its own
/// liquid.
#[allow(clippy::too_many_arguments)]
pub(super) fn update_hotbar(
    db: Res<ChemDb>,
    icons: Res<BookIconAssets>,
    local: Query<(Entity, &crate::containers::ActiveHand), With<LocalPlayer>>,
    items: HotbarItems,
    settings: Option<Res<crate::settings::Settings>>,
    instructions: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    mut cells: Query<
        (
            &HotbarCell,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut BoxShadow,
        ),
        Without<HotbarFill>,
    >,
    mut glasses: Query<(&HotbarGlass, &mut Node), (Without<HotbarFill>, Without<HotbarGlyph>)>,
    mut fills: Query<
        (
            &HotbarFill,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        (
            Without<HotbarCell>,
            Without<HotbarGlass>,
            Without<HotbarGlyph>,
        ),
    >,
    mut glyphs: Query<
        (&HotbarGlyph, &mut Node, &mut ImageNode),
        (Without<HotbarGlass>, Without<HotbarFill>),
    >,
    mut hints: Query<(&HotbarHint, &mut Visibility)>,
    mut texts: Query<(&HotbarText, &mut Text, &mut TextColor)>,
) {
    let Ok((owner, active)) = local.single() else {
        return;
    };
    let item_in = |hand: Hand| {
        items
            .iter()
            .find(|(entry, _, _, _)| entry.owner == owner && entry.slot == CarrySlot::Hand(hand))
    };
    // What the icon row draws for a hand: nothing, or an icon and its liquid.
    let shown = |hand: Hand| {
        item_in(hand).map(|(_, container, _, _)| {
            (
                ItemIcon::of(container),
                container.and_then(|container| Liquid::of(container, &db)),
            )
        })
    };
    let display = |on: bool| if on { Display::Flex } else { Display::None };

    for (cell, mut background, mut border, mut shadow) in &mut cells {
        let wanted_background = if item_in(cell.0).is_some() {
            HOTBAR_HOLDING
        } else {
            HOTBAR_EMPTY
        };
        let (wanted_border, wanted_shadow) = if cell.0 == active.0 {
            (
                HAND_ACCENT,
                BoxShadow(vec![ShadowStyle {
                    color: HAND_ACCENT.with_alpha(0.28),
                    x_offset: px(0),
                    y_offset: px(0),
                    spread_radius: px(0),
                    blur_radius: px(12),
                }]),
            )
        } else {
            (HOTBAR_EDGE, BoxShadow::default())
        };
        if background.0 != wanted_background {
            background.0 = wanted_background;
        }
        let wanted_border = BorderColor::all(wanted_border);
        if *border != wanted_border {
            *border = wanted_border;
        }
        if *shadow != wanted_shadow {
            *shadow = wanted_shadow;
        }
    }

    for (glass, mut node) in &mut glasses {
        let wanted = display(matches!(shown(glass.0), Some((ItemIcon::Glass, _))));
        if node.display != wanted {
            node.display = wanted;
        }
    }

    for (fill, mut node, mut color, mut surface) in &mut fills {
        let (height, wanted_color, wanted_surface) =
            slot_fill_paint(shown(fill.0).and_then(|(_, liquid)| liquid));
        if node.height != height {
            node.height = height;
        }
        if color.0 != wanted_color {
            color.0 = wanted_color;
        }
        let wanted_surface = BorderColor::all(wanted_surface);
        if *surface != wanted_surface {
            *surface = wanted_surface;
        }
    }

    for (glyph, mut node, mut image) in &mut glyphs {
        let (wanted_display, wanted) = match shown(glyph.0) {
            Some((ItemIcon::Glyph(icon), liquid)) => {
                (Display::Flex, Some((icons.image(icon), glyph_tint(liquid))))
            }
            _ => (Display::None, None),
        };
        if node.display != wanted_display {
            node.display = wanted_display;
        }
        if let Some((handle, tint)) = wanted {
            if image.image != handle {
                image.image = handle;
            }
            if image.color != tint {
                image.color = tint;
            }
        }
    }

    // Only on the active hand, and only when there is something to look at.
    // No "click to use" or "scroll to swap": those are learned in the first
    // ten seconds and then read as clutter forever after.
    for (hint, mut visibility) in &mut hints {
        let wanted = if hint.0 == active.0 && item_in(hint.0).is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }

    for (part, mut text, mut color) in &mut texts {
        let slot = match part {
            HotbarText::Side(slot)
            | HotbarText::Key(slot)
            | HotbarText::Name(slot)
            | HotbarText::Amount(slot) => *slot,
        };
        let item = item_in(slot);
        let (wanted, wanted_color) = match part {
            HotbarText::Side(_) => (
                text.0.clone(),
                if slot == active.0 {
                    HAND_ACCENT
                } else {
                    TEXT_DIM
                },
            ),
            HotbarText::Key(_) => (
                crate::local_input::presentation::binding_label(
                    "{inspect}",
                    settings
                        .as_deref()
                        .map_or(KeyCode::KeyI, |s| s.bindings.inspect),
                    instructions.as_deref(),
                ),
                HAND_ACCENT,
            ),
            // The label if it has one, else what the thing is.
            HotbarText::Name(_) => match item {
                Some((_, container, interactable, marked)) => (
                    clip_chars(
                        carried_item_name(container, interactable, marked),
                        HOTBAR_NAME_CHARS,
                    ),
                    if marked.is_some_and(|m| !m.0.trim().is_empty()) {
                        LABEL_INK
                    } else {
                        TEXT
                    },
                ),
                None => ("Empty".to_string(), TEXT_DIM.with_alpha(0.6)),
            },
            // Only a volume: an empty glass, a tool and a wrench all say what
            // they are through the icon already.
            HotbarText::Amount(_) => match item {
                Some((_, Some(container), _, _)) if !container.solution.is_empty() => (
                    format!("{}", container.solution.total_volume()),
                    TEXT_SECONDARY,
                ),
                _ => (String::new(), TEXT_SECONDARY),
            },
        };
        if text.0 != wanted {
            text.0 = wanted;
        }
        if color.0 != wanted_color {
            color.0 = wanted_color;
        }
    }
}

// ---------------------------------------------------------------------------
// Vitals
// ---------------------------------------------------------------------------
