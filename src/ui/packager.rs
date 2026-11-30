use super::*;
use bevy::input::{keyboard::KeyboardInput, ButtonState};

#[derive(Resource, Clone, PartialEq)]
pub(crate) struct PackagingDraft {
    pub machine: Option<Entity>,
    pub kind: ContainerKind,
    pub text: String,
    pub cursor: usize,
    pub editing: bool,
    pub nonce: u64,
    /// How much of the vessel each package takes; `None` fills it.
    pub amount: Option<Units>,
    /// The restock menu open on one form's card, if any.
    pub restock: Option<RestockDraft>,
}
impl Default for PackagingDraft {
    fn default() -> Self {
        Self {
            machine: None,
            kind: ContainerKind::Bottle,
            text: String::new(),
            cursor: 0,
            editing: false,
            nonce: 0,
            amount: None,
            restock: None,
        }
    }
}

/// How many empties of `form` to order, as typed into its card's menu.
#[derive(Clone, PartialEq)]
pub(crate) struct RestockDraft {
    pub form: ContainerKind,
    pub text: String,
    pub cursor: usize,
    pub editing: bool,
}
impl RestockDraft {
    pub fn count(&self) -> Option<u32> {
        let count = self.text.parse().ok()?;
        (1..=crate::machines::packaging::MAX_CARTON)
            .contains(&count)
            .then_some(count)
    }
}

/// A typed amount: the ChemMaster 5000's dispense volume, or how much the
/// packager pours into each package. Local presentation, like
/// [`PackagingDraft`].
#[derive(Resource, Clone, PartialEq, Default)]
pub(crate) struct AmountDraft {
    pub machine: Option<Entity>,
    pub text: String,
    pub cursor: usize,
    pub editing: bool,
}
impl AmountDraft {
    pub fn units(&self) -> Option<Units> {
        parse_amount(&self.text)
    }
    /// What the field shows: the text with a cursor while typing.
    pub fn shown(&self) -> String {
        let mut text = self.text.clone();
        if self.editing {
            text.insert(self.cursor.min(text.len()), '|');
        }
        text
    }
}

/// Characters an amount field can hold - plenty for `1000.00u`.
const AMOUNT_LIMIT: usize = 8;

/// A positive amount to the hundredth: `12`, `3.5`, `.25`. Exact - the field
/// never accepts a third decimal, so there is nothing to round.
pub(crate) fn parse_amount(text: &str) -> Option<Units> {
    let text = text.trim();
    if !crate::local_input::text_entry::amount_shape(text) {
        return None;
    }
    let (whole, decimals) = text.split_once('.').unwrap_or((text, ""));
    let whole: i32 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let hundredths: i32 = format!("{decimals:0<2}").parse().ok()?;
    let raw = whole.checked_mul(Units::SCALE)?.checked_add(hundredths)?;
    (raw > 0 && raw <= 10_000 * Units::SCALE).then_some(Units::from_raw(raw))
}

enum Edited {
    Submitted,
    Cancelled,
}

/// One frame of editing `text`: through the shared [`TextEntry`] session when
/// it exists, raw keyboard events otherwise. `None` while still editing.
fn edit(
    editor: Option<&mut crate::local_input::text_entry::TextEntry>,
    events: &mut MessageReader<KeyboardInput>,
    target: crate::local_input::text_entry::Target,
    text: &mut String,
    cursor: &mut usize,
    limit: usize,
) -> Option<Edited> {
    use crate::local_input::text_entry::Outcome;
    if let Some(editor) = editor {
        events.clear();
        let (at, outcome) = editor.apply(target, text)?;
        *cursor = at;
        return outcome.map(|outcome| match outcome {
            Outcome::Submit => Edited::Submitted,
            Outcome::Cancel => Edited::Cancelled,
        });
    }
    for event in events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }
        let at = (*cursor).min(text.len());
        match event.key_code {
            KeyCode::Enter | KeyCode::NumpadEnter => return Some(Edited::Submitted),
            KeyCode::Escape | KeyCode::Tab => return Some(Edited::Cancelled),
            KeyCode::Home => *cursor = 0,
            KeyCode::End => *cursor = text.len(),
            KeyCode::ArrowLeft | KeyCode::Backspace => {
                if let Some((before, _)) = text[..at].char_indices().next_back() {
                    if event.key_code == KeyCode::Backspace {
                        text.replace_range(before..at, "");
                    }
                    *cursor = before;
                }
            }
            KeyCode::ArrowRight | KeyCode::Delete => {
                if let Some(c) = text[at..].chars().next() {
                    let end = at + c.len_utf8();
                    if event.key_code == KeyCode::Delete {
                        text.replace_range(at..end, "");
                    } else {
                        *cursor = end;
                    }
                }
            }
            _ => {
                if let Some(typed) = &event.text {
                    let room = limit.saturating_sub(text.chars().count());
                    let typed: String = typed
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(room)
                        .collect();
                    let mut next = text.clone();
                    next.insert_str(at, &typed);
                    use crate::local_input::text_entry::{accepts, Target};
                    if !matches!(target, Target::Amount(_) | Target::Restock(_))
                        || accepts(target, &next)
                    {
                        *text = next;
                        *cursor = at + typed.len();
                    }
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn type_label(
    mut editor: Option<ResMut<crate::local_input::text_entry::TextEntry>>,
    mut events: MessageReader<KeyboardInput>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    machines: Query<&Machine>,
    mut draft: ResMut<PackagingDraft>,
    mut amount: ResMut<AmountDraft>,
    mut set_amount: MessageWriter<crate::machines::SetDispenseAmount>,
) {
    use crate::local_input::text_entry::Target;
    let claimed = modes.iter().find_map(|mode| mode.claimed_machine());
    let kind = |e: &Entity| machines.get(*e).ok().map(|m| m.kind);
    let machine_is_packager = |e: Entity| kind(&e) == Some(MachineKind::Packager);
    let machine = claimed.filter(|e| kind(e) == Some(MachineKind::Packager));
    if draft.machine != machine {
        let nonce = draft.nonce;
        *draft = PackagingDraft {
            machine,
            nonce,
            ..default()
        };
    }
    let amount_machine = claimed.filter(|e| {
        matches!(
            kind(e),
            Some(MachineKind::ChemMaster5000 | MachineKind::Packager)
        )
    });
    if amount.machine != amount_machine {
        *amount = AmountDraft {
            machine: amount_machine,
            ..default()
        };
    }
    if draft.editing {
        if let Some(machine) = machine {
            let PackagingDraft { text, cursor, .. } = &mut *draft;
            if edit(
                editor.as_deref_mut(),
                &mut events,
                Target::Packaging(machine),
                text,
                cursor,
                crate::labels::MAX_LABEL,
            )
            .is_some()
            {
                draft.editing = false;
            }
        }
    } else if amount.editing {
        if let Some(machine) = amount_machine {
            let AmountDraft { text, cursor, .. } = &mut *amount;
            if let Some(edited) = edit(
                editor.as_deref_mut(),
                &mut events,
                Target::Amount(machine),
                text,
                cursor,
                AMOUNT_LIMIT,
            ) {
                amount.editing = false;
                // The ChemMaster has one dispense volume; a typed amount is
                // only another way of choosing it. At the packager it is the
                // amount each package takes.
                if let (Edited::Submitted, Some(units)) = (edited, amount.units()) {
                    if kind(&machine) == Some(MachineKind::ChemMaster5000) {
                        set_amount.write(crate::machines::SetDispenseAmount {
                            machine,
                            amount: units,
                        });
                    } else if machine_is_packager(machine) {
                        draft.amount = Some(units);
                    }
                }
            }
        }
    } else if let (Some(machine), Some(restock)) = (
        machine,
        draft.restock.as_mut().filter(|restock| restock.editing),
    ) {
        let RestockDraft { text, cursor, .. } = &mut *restock;
        if edit(
            editor.as_deref_mut(),
            &mut events,
            Target::Restock(machine),
            text,
            cursor,
            crate::machines::packaging::MAX_CARTON_DIGITS,
        )
        .is_some()
        {
            restock.editing = false;
        }
    } else {
        events.clear();
        return;
    }
    // Keyboard input belongs to this field, including Escape and rebound keys.
    keys.reset_all();
}

#[derive(Component)]
pub(super) struct ScrollArea(pub usize);

/// The pH/temperature line of a beaker or the chamber, patched every frame by
/// [`update_live_readouts`] so drift never has to rebuild the panel - a
/// rebuild is what kept snapping the scroll back to the top.
#[derive(Component)]
pub(super) struct LiveReadout(Entity);

fn ph_and_temperature(s: &chem_sim::Solution) -> String {
    format!("pH {:.2}  |  {:.1}K", s.ph(), s.temperature.0)
}

pub(super) fn update_live_readouts(
    mut texts: Query<(&LiveReadout, &mut Text)>,
    containers: Query<&Container>,
    buffers: Query<&Buffer>,
) {
    for (readout, mut text) in &mut texts {
        let solution = containers
            .get(readout.0)
            .map(|c| &c.solution)
            .or_else(|_| buffers.get(readout.0).map(|b| &b.0));
        if let Ok(solution) = solution {
            let line = ph_and_temperature(solution);
            if text.0 != line {
                text.0 = line;
            }
        }
    }
}

fn column(width: f32) -> Node {
    Node {
        width: percent(width),
        min_width: px(0),
        flex_direction: FlexDirection::Column,
        row_gap: px(5),
        ..default()
    }
}
fn list(height: f32) -> Node {
    Node {
        height: px(height),
        width: percent(100),
        flex_direction: FlexDirection::Column,
        row_gap: px(7),
        overflow: Overflow::scroll_y(),
        ..default()
    }
}

/// One reagent as a card in the recipe book's swatch-and-name style: colour
/// stripe, name, amount and purity, then whatever moves it.
fn reagent_card(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    solution: &chem_sim::Solution,
    reagent: ReagentId,
    amount: Units,
    width: Val,
    buttons: impl FnOnce(&mut ChildSpawnerCommands),
) {
    let definition = db.reagents.get(reagent);
    let [r, g, b] = definition.color;
    let color = Color::srgb(r, g, b);
    parent
        .spawn((
            Node {
                width,
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
                padding: UiRect::axes(px(9), px(7)),
                border: UiRect::left(px(4)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.05)),
            BorderColor::all(color),
        ))
        .with_children(|card| {
            card.spawn(row()).with_children(|title| {
                title.spawn(swatch_chip(color));
                title.spawn(label(definition.name.clone(), 15.0, TEXT));
            });
            card.spawn(row()).with_children(|facts| {
                facts.spawn(label(amount.to_string(), 14.0, BOOK_ACCENT));
                facts.spawn(label(
                    format!("{:.0}% pure", solution.purity_of(reagent) * 100.0),
                    13.0,
                    TEXT_DIM,
                ));
            });
            buttons(card);
        });
}

/// The click-to-type box for an [`AmountDraft`]. `idle` is what it says
/// while nobody is typing; `highlighted` marks it as the amount in use.
pub(super) fn amount_field(
    parent: &mut ChildSpawnerCommands,
    draft: &AmountDraft,
    idle: String,
    highlighted: bool,
) {
    let (shown, color) = if draft.editing {
        (draft.shown(), LABEL_INK)
    } else {
        (idle, TEXT)
    };
    parent
        .spawn((
            Button,
            Node {
                min_width: px(84),
                padding: UiRect::axes(px(10), px(6)),
                margin: UiRect::all(px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                justify_content: JustifyContent::Center,
                ..default()
            },
            BackgroundColor(PANEL_BG),
            BorderColor::all(if draft.editing {
                LABEL_INK
            } else if highlighted {
                BUTTON_ACTIVE_BORDER
            } else {
                TEXT_DIM
            }),
            PreserveButtonBackground,
            PanelAction::FocusAmount,
        ))
        .with_children(|field| {
            field.spawn(label(shown, FONT_SIZE_LABEL, color));
        });
}

fn readings(
    parent: &mut ChildSpawnerCommands,
    solution: Option<&chem_sim::Solution>,
    source: Option<Entity>,
) {
    if let Some(s) = solution {
        parent.spawn(label(
            format!("{} / {}", s.total_volume(), s.max_volume()),
            13.0,
            TEXT,
        ));
        let mut line = parent.spawn(label(ph_and_temperature(s), 13.0, TEXT));
        if let Some(source) = source {
            line.insert(LiveReadout(source));
        }
        parent.spawn(label(
            format!("Purity {:.1}%", s.average_purity() * 100.0),
            12.0,
            TEXT_DIM,
        ));
    }
}
/// The loaded beaker and the packager's own vessel, pours between them, a
/// form drawn from stock, a label, how much, and Package. Each package is a
/// proportional portion of everything in the vessel.
#[allow(clippy::too_many_arguments)]
pub(super) fn body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    beaker: Option<Entity>,
    loaded: Option<&Container>,
    vessel: Option<&chem_sim::Solution>,
    stock: Option<&crate::machines::ContainerStock>,
    draft: &PackagingDraft,
    amount_draft: &AmountDraft,
    scroll: f32,
    shift: &Shift,
    station: Option<&StationData>,
) {
    let title = section_title_color(MachineKind::Packager);
    panel
        .spawn((
            Node {
                width: percent(100),
                column_gap: px(16),
                padding: UiRect::bottom(px(12)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|bottom| {
            bottom.spawn(column(60.0)).with_children(|forms| {
                forms.spawn(label("PACKAGE", 13.0, title));
                forms.spawn(wrap_row()).with_children(|grid| {
                    for kind in crate::machines::packaging::FORMS {
                        let count = stock.map_or(0, |s| s.count(kind));
                        let selected = draft.kind == kind;
                        let restock = draft.restock.as_ref().filter(|r| r.form == kind);
                        let (face, edge) =
                            button_colors(ButtonTone::Choice, Interaction::None, selected);
                        grid.spawn((
                            Node {
                                flex_basis: percent(18),
                                flex_grow: 1.0,
                                min_width: px(136),
                                padding: UiRect::all(px(6)),
                                margin: UiRect::all(px(3)),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(3),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            BackgroundColor(face),
                            BorderColor::all(edge),
                        ))
                        .with_children(|card| {
                            // The restock menu opens over this face, so the
                            // card never changes size.
                            card.spawn(Node {
                                flex_direction: FlexDirection::Column,
                                align_items: AlignItems::Center,
                                row_gap: px(3),
                                ..default()
                            })
                            .with_children(|face| {
                                face.spawn((
                                    Node {
                                        width: percent(100),
                                        height: px(48),
                                        justify_content: JustifyContent::Center,
                                        align_items: AlignItems::Center,
                                        border_radius: BorderRadius::all(px(4)),
                                        ..default()
                                    },
                                    BackgroundColor(Color::srgba(0.025, 0.04, 0.055, 0.55)),
                                ))
                                .with_children(|stage| {
                                    stage.spawn(portrait(
                                        icons,
                                        ItemArt::Container(kind),
                                        64.0,
                                        48.0,
                                    ));
                                    stage
                                        .spawn((
                                            Node {
                                                position_type: PositionType::Absolute,
                                                right: px(3),
                                                top: px(2),
                                                padding: UiRect::axes(px(4), px(1)),
                                                border_radius: BorderRadius::all(px(3)),
                                                ..default()
                                            },
                                            BackgroundColor(PANEL_BG),
                                        ))
                                        .with_children(|badge| {
                                            badge.spawn(label(
                                                format!("x{count}"),
                                                11.0,
                                                if count == 0 {
                                                    ERROR_TEXT
                                                } else {
                                                    TEXT_SECONDARY
                                                },
                                            ));
                                        });
                                });
                                face.spawn((
                                    label(
                                        kind.label(),
                                        12.0,
                                        if count == 0 { TEXT_DIM } else { TEXT },
                                    ),
                                    TextLayout {
                                        justify: Justify::Center,
                                        ..default()
                                    },
                                    Node {
                                        min_height: px(28),
                                        max_width: percent(100),
                                        ..default()
                                    },
                                ));
                                face.spawn(label(kind.capacity().to_string(), 11.0, title));
                                if let (Some(restock), Some(station)) = (restock, station) {
                                    restock_menu(face, restock, shift, station);
                                }
                            });
                            card.spawn(Node {
                                width: percent(100),
                                column_gap: px(4),
                                ..default()
                            })
                            .with_children(|buttons| {
                                let mut select = buttons.spawn(styled_button_with_node(
                                    "Select",
                                    PanelAction::Package(kind),
                                    ButtonTone::Choice,
                                    card_button(),
                                ));
                                select.insert((
                                    TooltipSource::new(
                                        kind.label(),
                                        format!(
                                            "{} capacity. {count} empty containers in stock.{}",
                                            kind.capacity(),
                                            kind.charge_fuse().map_or(String::new(), |fuse| {
                                                format!(
                                                " {fuse:.0}s fuse; requires an explosive payload."
                                            )
                                            })
                                        ),
                                    ),
                                    accessibility_label(
                                        format!(
                                            "{}: {} capacity, {count} in stock{}",
                                            kind.label(),
                                            kind.capacity(),
                                            if selected { ", selected" } else { "" }
                                        ),
                                        Role::Button,
                                    ),
                                ));
                                if selected {
                                    select.insert(Selected);
                                }
                                let mut open = buttons.spawn(styled_button_with_node(
                                    "Restock",
                                    PanelAction::Restock(kind),
                                    ButtonTone::Utility,
                                    card_button(),
                                ));
                                open.insert(accessibility_label(
                                    format!("Restock {}", kind.label()),
                                    Role::Button,
                                ));
                                if restock.is_some() {
                                    open.insert(Selected);
                                }
                            });
                        });
                    }
                });
            });
            bottom.spawn(column(38.0)).with_children(|output| {
                output.spawn(styled_button(
                    "Label",
                    PanelAction::FocusPackageLabel,
                    ButtonTone::Utility,
                ));
                let auto =
                    vessel.map_or(String::new(), |s| crate::machines::automatic_label(s, db));
                let shown = if draft.text.is_empty() {
                    if auto.is_empty() {
                        "Unlabelled".into()
                    } else {
                        auto
                    }
                } else if draft.editing {
                    let mut text = draft.text.clone();
                    text.insert(draft.cursor.min(text.len()), '|');
                    text
                } else {
                    draft.text.clone()
                };
                output
                    .spawn((
                        Button,
                        Node {
                            width: percent(100),
                            height: px(60),
                            padding: UiRect::all(px(10)),
                            border: UiRect::all(px(1)),
                            overflow: Overflow::scroll_y(),
                            ..default()
                        },
                        BackgroundColor(PANEL_BG),
                        BorderColor::all(if draft.editing { LABEL_INK } else { TEXT_DIM }),
                        PreserveButtonBackground,
                        PanelAction::FocusPackageLabel,
                    ))
                    .with_children(|field| {
                        field.spawn((
                            label(
                                shown,
                                15.0,
                                if draft.text.is_empty() {
                                    TEXT_DIM
                                } else {
                                    LABEL_INK
                                },
                            ),
                            // A typed label can be one long run with no spaces;
                            // word-boundary wrapping would let it spill out of the box.
                            TextLayout {
                                linebreak: LineBreak::AnyCharacter,
                                ..default()
                            },
                            Node {
                                max_width: percent(100),
                                ..default()
                            },
                        ));
                    });
                let fill = draft
                    .amount
                    .map_or(draft.kind.capacity(), |amount| amount.min(draft.kind.capacity()));
                let amount = vessel.map_or(Units::ZERO, |s| s.total_volume().min(fill));
                // What goes in, then Full or a typed amount: the same pair the
                // ChemMaster's transfer volume uses. One line, so Package stays
                // in view on a small screen.
                output.spawn(wrap_row()).with_children(|row| {
                    row.spawn((
                        label(format!("{}  |  {}", draft.kind.label(), amount), 13.0, TEXT),
                        Node {
                            margin: UiRect::right(px(6)),
                            ..default()
                        },
                    ));
                    let mut full =
                        row.spawn(styled_button("Full", PanelAction::PackageFull, ButtonTone::Choice));
                    if draft.amount.is_none() {
                        full.insert(Selected);
                    }
                    amount_field(
                        row,
                        amount_draft,
                        draft.amount.map_or("Custom".into(), |amount| amount.to_string()),
                        draft.amount.is_some(),
                    );
                });
                let in_stock = stock.is_some_and(|s| s.count(draft.kind) > 0);
                let payload = amount.is_positive()
                    && (draft.kind.charge_fuse().is_none()
                        || vessel.is_some_and(|s| {
                            s.iter()
                                .any(|(r, _)| db.reagents.get(r).explosive.is_some())
                        }));
                if !in_stock {
                    output.spawn(label(
                        format!("No {} in stock", draft.kind.label()),
                        14.0,
                        TEXT_DIM,
                    ));
                } else if payload {
                    output.spawn(styled_button(
                        "Package",
                        PanelAction::FinishPackage,
                        ButtonTone::Primary,
                    ));
                } else {
                    output.spawn(label("Package unavailable", 14.0, TEXT_DIM));
                }
            });
        });
    panel
        .spawn(Node {
            width: percent(100),
            column_gap: px(16),
            ..default()
        })
        .with_children(|top| {
            let room = |s: &chem_sim::Solution| s.available_volume().is_positive();
            let tone = |ready: bool| {
                if ready {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Disabled
                }
            };
            // The slot takes any container; a sprayer is loaded right here.
            let slot_name = loaded.map_or("Beaker", |c| c.kind.label());
            top.spawn(column(24.0)).with_children(|p| {
                p.spawn(label(slot_name.to_uppercase(), 13.0, title));
                beaker_preview_sized(p, beaker, 72.0, 88.0);
                readings(p, loaded.map(|c| &c.solution), beaker);
                if let Some(glass) = loaded {
                    p.spawn(styled_button(
                        "Pour into vessel",
                        PanelAction::PackagerPour(true),
                        tone(!glass.solution.is_empty() && vessel.is_some_and(room)),
                    ));
                    p.spawn(styled_button(
                        "Eject",
                        PanelAction::Eject(MachineSlot::A),
                        ButtonTone::Utility,
                    ));
                }
            });
            top.spawn(column(24.0)).with_children(|p| {
                p.spawn(label("VESSEL", 13.0, title));
                readings(p, vessel, None);
                let full = vessel.is_some_and(|s| !s.is_empty());
                p.spawn(styled_button(
                    format!("Pour into {}", slot_name.to_lowercase()),
                    PanelAction::PackagerPour(false),
                    tone(full && loaded.is_some_and(|c| room(&c.solution))),
                ));
                if full {
                    hold_to_empty(p, "Empty", MachineSlot::A);
                }
            });
            top.spawn(column(48.0)).with_children(|p| {
                p.spawn(label("CONTENTS", 13.0, title));
                p.spawn((
                    list(112.0),
                    ScrollPosition(Vec2::new(0.0, scroll)),
                    ScrollPane,
                    ScrollArea(0),
                ))
                .with_children(|list| {
                    let Some(solution) = vessel else {
                        return;
                    };
                    if solution.is_empty() {
                        list.spawn(label("Empty", 13.0, TEXT_DIM));
                    }
                    for (reagent, amount) in solution.iter() {
                        reagent_card(list, db, solution, reagent, amount, percent(100), |_| {});
                    }
                });
            });
        });
}

/// A form card's own Select / Restock pair, sharing the card's width.
fn card_button() -> Node {
    Node {
        flex_grow: 1.0,
        padding: UiRect::axes(px(4), px(4)),
        margin: UiRect::ZERO,
        ..machine_button_node()
    }
}

/// How many empties to order, what Miner Sato charges for them, and Buy:
/// laid over a form card's face. The carton arrives in the mailbox.
fn restock_menu(
    face: &mut ChildSpawnerCommands,
    restock: &RestockDraft,
    shift: &Shift,
    station: &StationData,
) {
    let order = restock
        .count()
        .map(|count| NpcRequisitionKind::SatoCarton(restock.form, count));
    let price = order.and_then(|order| order.price(shift, station, None));
    let affordable = price.is_some_and(|price| price <= shift.credits);
    let shown = if restock.editing {
        let mut text = restock.text.clone();
        text.insert(restock.cursor.min(text.len()), '|');
        text
    } else if restock.text.is_empty() {
        "0".into()
    } else {
        restock.text.clone()
    };
    face.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            right: px(0),
            top: px(0),
            bottom: px(0),
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            row_gap: px(4),
            padding: UiRect::all(px(4)),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(INSET_BG),
    ))
    .with_children(|menu| {
        menu.spawn((
            Button,
            Node {
                width: percent(100),
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                justify_content: JustifyContent::Center,
                ..default()
            },
            BackgroundColor(PANEL_BG),
            BorderColor::all(if restock.editing { LABEL_INK } else { TEXT_DIM }),
            PreserveButtonBackground,
            PanelAction::FocusRestockCount,
            accessibility_label(format!("Restock count: {}", restock.text), Role::Button),
        ))
        .with_children(|field| {
            field.spawn(label(
                format!("x{shown}"),
                15.0,
                if restock.editing { LABEL_INK } else { TEXT },
            ));
        });
        menu.spawn((
            label(
                price.map_or("- cr".into(), |price| format!("{price} cr")),
                14.0,
                if affordable { TEXT } else { TEXT_DIM },
            ),
            Node {
                align_self: AlignSelf::Center,
                ..default()
            },
        ));
        menu.spawn(styled_button_with_node(
            "Buy",
            // A disabled Buy never fires, so an empty count is never sent.
            PanelAction::NpcPack(order.unwrap_or(NpcRequisitionKind::SatoCarton(restock.form, 0))),
            if affordable {
                ButtonTone::Primary
            } else {
                ButtonTone::Disabled
            },
            Node {
                margin: UiRect::ZERO,
                padding: UiRect::axes(px(11), px(4)),
                ..machine_button_node()
            },
        ));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::keyboard::{Key, NativeKey};

    fn setup() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<PackagingDraft>()
            .init_resource::<AmountDraft>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_message::<KeyboardInput>()
            .add_message::<crate::machines::SetDispenseAmount>()
            .add_systems(Update, type_label);
        let mut solution = chem_sim::Solution::new(Units::whole(300));
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let _ = solution.add(db.reagent("water"), Units::whole(20));
        let machine = app
            .world_mut()
            .spawn(Machine::new(MachineKind::Packager))
            .id();
        let mut beaker = Container::new(ContainerKind::LargeBeaker);
        beaker.solution = solution;
        app.world_mut().spawn((beaker, InSlot(machine)));
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::UsingMachine(machine)))
            .id();
        app.update();
        app.world_mut().resource_mut::<PackagingDraft>().editing = true;
        (app, player, machine)
    }
    fn press(app: &mut App, key_code: KeyCode, text: &str) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key_code);
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: (!text.is_empty()).then(|| text.into()),
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
        app.update();
    }
    #[test]
    fn typed_amounts_parse_to_the_hundredth() {
        assert_eq!(parse_amount("12"), Some(Units::whole(12)));
        assert_eq!(parse_amount(" 2.75 "), Some(Units::from_raw(275)));
        assert_eq!(parse_amount(".5"), Some(Units::from_raw(50)));
        assert_eq!(parse_amount("3."), Some(Units::whole(3)));
        for bad in [
            "", ".", "0.00", "0.004", "1.2.3", "-3", "2u", "abc", "99999",
        ] {
            assert_eq!(parse_amount(bad), None, "{bad}");
        }
    }

    #[test]
    fn label_typing_consumes_shortcuts_and_edits_unicode_at_the_cursor() {
        let (mut app, player, _) = setup();
        press(&mut app, KeyCode::KeyI, "eau é");
        assert!(!app
            .world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::KeyI));
        press(&mut app, KeyCode::ArrowLeft, "");
        press(&mut app, KeyCode::KeyW, "très ");
        assert_eq!(app.world().resource::<PackagingDraft>().text, "eau très é");
        press(&mut app, KeyCode::Delete, "");
        assert_eq!(app.world().resource::<PackagingDraft>().text, "eau très ");
        press(&mut app, KeyCode::Escape, "");
        assert!(!app.world().resource::<PackagingDraft>().editing);
        assert!(!app
            .world()
            .resource::<ButtonInput<KeyCode>>()
            .just_pressed(KeyCode::Escape));
        assert!(matches!(
            app.world().get::<InteractionMode>(player),
            Some(InteractionMode::UsingMachine(_))
        ));
    }
    #[test]
    fn draft_survives_live_updates_and_inspection_but_clears_after_leaving() {
        let (mut app, player, machine) = setup();
        press(&mut app, KeyCode::KeyW, "Fresh water");
        press(&mut app, KeyCode::Enter, "");
        let beaker = app
            .world_mut()
            .query_filtered::<Entity, With<InSlot>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .temperature
            .0 += 5.0;
        app.update();
        let item = app.world_mut().spawn_empty().id();
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Inspecting {
                item,
                machine: Some(machine),
            });
        app.update();
        assert_eq!(app.world().resource::<PackagingDraft>().text, "Fresh water");
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Roaming);
        app.update();
        let draft = app.world().resource::<PackagingDraft>();
        assert!(draft.text.is_empty());
        assert_eq!(draft.kind, ContainerKind::Bottle);
    }
}
