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
        }
    }
}

/// A typed transfer amount, shared by the ChemMaster 5000 (where submitting it
/// sets the dispense volume) and the Mixing Chamber (where every transfer row
/// gets a button for it). Local presentation, like [`PackagingDraft`].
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
                    if !matches!(target, crate::local_input::text_entry::Target::Amount(_))
                        || crate::local_input::text_entry::amount_shape(&next)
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
    machines: Query<(&Machine, Option<&Buffer>)>,
    mut draft: ResMut<PackagingDraft>,
    mut amount: ResMut<AmountDraft>,
    mut dispense: Query<&mut DispenseAmount>,
) {
    use crate::local_input::text_entry::Target;
    let claimed = modes.iter().find_map(|mode| mode.claimed_machine());
    let kind = |e: &Entity| machines.get(*e).ok().map(|(m, _)| m.kind);
    let machine = claimed.filter(|e| kind(e) == Some(MachineKind::MixingChamber));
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
            Some(MachineKind::MixingChamber | MachineKind::ChemMaster5000)
        )
    });
    if amount.machine != amount_machine {
        *amount = AmountDraft {
            machine: amount_machine,
            ..default()
        };
    }
    if machine
        .and_then(|e| machines.get(e).ok())
        .and_then(|(_, b)| b)
        .is_some_and(|b| b.0.is_empty())
        && !draft.editing
    {
        draft.text.clear();
        draft.cursor = 0;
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
                // only another way of choosing it.
                if let (Edited::Submitted, Some(units), Ok(mut chosen)) =
                    (edited, amount.units(), dispense.get_mut(machine))
                {
                    chosen.0 = units;
                }
            }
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

/// A compact action button, so a card's controls fit beside their label.
fn small_button(parent: &mut ChildSpawnerCommands, text: impl Into<String>, action: PanelAction) {
    parent
        .spawn(styled_button(text, action, ButtonTone::Primary))
        .insert(Node {
            padding: UiRect::axes(px(8), px(4)),
            margin: UiRect::all(px(2)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect {
                left: px(1),
                right: px(1),
                top: px(1),
                bottom: px(2),
            },
            border_radius: BorderRadius::all(px(4)),
            ..default()
        });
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

/// Where each side's transfer buttons pour, chosen with the Send-to toggle
/// above its list: indexed A, B, chamber. Local presentation only.
#[derive(Resource, Clone, PartialEq)]
pub(crate) struct TransferTargets([MachineSlot; 3]);
impl Default for TransferTargets {
    fn default() -> Self {
        Self([MachineSlot::C, MachineSlot::C, MachineSlot::A])
    }
}
fn side(slot: MachineSlot) -> usize {
    match slot {
        MachineSlot::A => 0,
        MachineSlot::B => 1,
        MachineSlot::C => 2,
    }
}
impl TransferTargets {
    pub fn get(&self, from: MachineSlot) -> MachineSlot {
        self.0[side(from)]
    }
    pub fn set(&mut self, from: MachineSlot, to: MachineSlot) {
        self.0[side(from)] = to;
    }
}

/// What a transfer button does, by where it pours from and to. `C` is the
/// chamber.
fn transfer(reagent: ReagentId, units: Units, from: MachineSlot, to: MachineSlot) -> PanelAction {
    match (from, to) {
        (MachineSlot::C, slot) => PanelAction::ToContainer(reagent, units, slot),
        (slot, MachineSlot::C) => PanelAction::ToBuffer(reagent, units, slot),
        (slot, _) => PanelAction::ToOtherBeaker(reagent, units, slot),
    }
}

fn place_name(slot: MachineSlot) -> &'static str {
    match slot {
        MachineSlot::A => "Beaker A",
        MachineSlot::B => "Beaker B",
        MachineSlot::C => "Mixing Chamber",
    }
}

/// The Send-to toggle: one lit button per place this side can pour into, so
/// where a click goes is readable before clicking anything.
fn send_to(
    parent: &mut ChildSpawnerCommands,
    from: MachineSlot,
    to: MachineSlot,
    options: &[MachineSlot],
) {
    parent.spawn(label("SEND TO", 12.0, TEXT_DIM));
    // Never wraps: the choices sit side by side at equal widths.
    parent
        .spawn(Node {
            width: percent(100),
            max_width: px(360),
            column_gap: px(4),
            ..default()
        })
        .with_children(|line| {
            for option in options {
                let mut choice = line.spawn(styled_button(
                    place_name(*option),
                    PanelAction::SetTransferTarget(from, *option),
                    ButtonTone::Choice,
                ));
                choice.insert(Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    padding: UiRect::axes(px(6), px(6)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect {
                        left: px(1),
                        right: px(1),
                        top: px(1),
                        bottom: px(2),
                    },
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                });
                if *option == to {
                    choice.insert(Selected);
                }
            }
        });
}

/// 5u / 10u / All and the typed amount. With nothing typed yet the last
/// button opens the amount field instead.
fn amount_buttons(
    parent: &mut ChildSpawnerCommands,
    amount: Units,
    custom: Option<Units>,
    action: impl Fn(Units) -> PanelAction,
) {
    parent.spawn(wrap_row()).with_children(|controls| {
        for n in [5, 10] {
            small_button(controls, format!("{n}u"), action(Units::whole(n)));
        }
        small_button(controls, "All", action(amount));
        match custom {
            Some(units) => small_button(controls, units.to_string(), action(units)),
            None => small_button(controls, "Custom", PanelAction::FocusAmount),
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn beaker_contents(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    solution: Option<&chem_sim::Solution>,
    slot: MachineSlot,
    other_loaded: bool,
    locked: bool,
    custom: Option<Units>,
    targets: &TransferTargets,
    scroll: f32,
) {
    let (other, area) = match slot {
        MachineSlot::B => (MachineSlot::A, 1),
        _ => (MachineSlot::B, 0),
    };
    // Pouring into an empty slot is impossible, so that choice falls back to
    // the chamber rather than leaving buttons that do nothing.
    let to = match targets.get(slot) {
        target if target == other && !other_loaded => MachineSlot::C,
        target => target,
    };
    if !locked && solution.is_some() {
        let options: &[MachineSlot] = if other_loaded {
            &[MachineSlot::C, other]
        } else {
            &[MachineSlot::C]
        };
        send_to(parent, slot, to, options);
    }
    parent
        .spawn((
            list(230.0),
            ScrollPosition(Vec2::new(0.0, scroll)),
            ScrollPane,
            ScrollArea(area),
        ))
        .with_children(|list| {
            let Some(solution) = solution else {
                list.spawn(label("No beaker loaded", 13.0, TEXT_DIM));
                return;
            };
            if solution.is_empty() {
                list.spawn(label("Empty", 13.0, TEXT_DIM));
            }
            for (reagent, amount) in solution.iter() {
                reagent_card(list, db, solution, reagent, amount, percent(100), |card| {
                    if !locked {
                        amount_buttons(card, amount, custom, |n| transfer(reagent, n, slot, to));
                    }
                });
            }
        });
}

/// The chamber's contents as a full-width grid of cards, several to a row, so
/// a long mixture reads at a glance instead of one line per scroll.
#[allow(clippy::too_many_arguments)]
fn chamber_contents(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    solution: Option<&chem_sim::Solution>,
    locked: bool,
    custom: Option<Units>,
    targets: &TransferTargets,
    loaded: [bool; 2],
    scroll: f32,
) {
    parent.spawn(label(
        "CHAMBER CONTENTS",
        13.0,
        section_title_color(MachineKind::MixingChamber),
    ));
    let options: Vec<MachineSlot> = [MachineSlot::A, MachineSlot::B]
        .into_iter()
        .zip(loaded)
        .filter_map(|(slot, loaded)| loaded.then_some(slot))
        .collect();
    let to = Some(targets.get(MachineSlot::C))
        .filter(|slot| options.contains(slot))
        .or(options.first().copied());
    if !locked {
        if let Some(to) = to {
            send_to(parent, MachineSlot::C, to, &options);
        }
    }
    parent
        .spawn((
            Node {
                width: percent(100),
                max_height: px(250),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_content: AlignContent::FlexStart,
                column_gap: px(6),
                row_gap: px(6),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPosition(Vec2::new(0.0, scroll)),
            ScrollPane,
            ScrollArea(2),
        ))
        .with_children(|grid| {
            let Some(solution) = solution.filter(|s| !s.is_empty()) else {
                grid.spawn(label("Empty", 13.0, TEXT_DIM));
                return;
            };
            for (reagent, amount) in solution.iter() {
                reagent_card(grid, db, solution, reagent, amount, percent(23.5), |card| {
                    if let (false, Some(to)) = (locked, to) {
                        amount_buttons(card, amount, custom, |n| {
                            transfer(reagent, n, MachineSlot::C, to)
                        });
                    }
                });
            }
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
fn beaker(
    parent: &mut ChildSpawnerCommands,
    title: &str,
    entity: Option<Entity>,
    loaded: Option<&Container>,
    slot: MachineSlot,
    locked: bool,
) {
    parent.spawn(column(21.0)).with_children(|p| {
        p.spawn(label(title, 15.0, TEXT));
        beaker_preview_sized(p, entity, 72.0, 88.0);
        readings(p, loaded.map(|c| &c.solution), entity);
        if !locked && loaded.is_some_and(|c| !c.solution.is_empty()) {
            super::ph_buffer_buttons(p, slot);
        }
        if !locked && entity.is_some() {
            p.spawn(styled_button(
                "Eject",
                PanelAction::Eject(slot),
                ButtonTone::Utility,
            ));
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    machine: Entity,
    buffer: Option<&Buffer>,
    a: Option<Entity>,
    ca: Option<&Container>,
    b: Option<Entity>,
    cb: Option<&Container>,
    agitation: Option<&AgitationRun>,
    draft: &PackagingDraft,
    amount: &AmountDraft,
    targets: &TransferTargets,
    scroll: [f32; 5],
) {
    let locked = agitation.is_some();
    let custom = amount.units();
    if !locked {
        panel.spawn(wrap_row()).with_children(|r| {
            r.spawn(label("METER A → CHAMBER", 12.0, TEXT_SECONDARY));
            let dose = custom.unwrap_or(Units::whole(10));
            for rate in [1.0, 2.0, 4.0, 8.0] {
                r.spawn(button(
                    format!("{dose} at {rate:.0}u/s"),
                    crate::bench::ui::MixerControl {
                        rate,
                        amount: dose,
                        running: true,
                    },
                ));
            }
            r.spawn(button(
                "Stop feed",
                crate::bench::ui::MixerControl {
                    rate: 1.0,
                    amount: dose,
                    running: false,
                },
            ));
        });

        panel.spawn(wrap_row()).with_children(|line| {
            line.spawn(label(
                "CUSTOM AMOUNT",
                12.0,
                section_title_color(MachineKind::MixingChamber),
            ));
            let idle = match custom {
                Some(units) => units.to_string(),
                None if amount.text.trim().is_empty() => "Type amount".into(),
                None => format!("Invalid: {}", amount.text),
            };
            amount_field(line, amount, idle, custom.is_some());
        });
    }
    panel
        .spawn(Node {
            width: percent(100),
            column_gap: px(10),
            ..default()
        })
        .with_children(|top| {
            top.spawn(column(29.0)).with_children(|p| {
                p.spawn(label(
                    "A CONTENTS",
                    12.0,
                    section_title_color(MachineKind::MixingChamber),
                ));
                beaker_contents(
                    p,
                    db,
                    ca.map(|c| &c.solution),
                    MachineSlot::A,
                    cb.is_some(),
                    locked,
                    custom,
                    targets,
                    scroll[0],
                );
            });
            beaker(top, "BEAKER A", a, ca, MachineSlot::A, locked);
            beaker(top, "BEAKER B", b, cb, MachineSlot::B, locked);
            top.spawn(column(29.0)).with_children(|p| {
                p.spawn(label(
                    "B CONTENTS",
                    12.0,
                    section_title_color(MachineKind::MixingChamber),
                ));
                beaker_contents(
                    p,
                    db,
                    cb.map(|c| &c.solution),
                    MachineSlot::B,
                    ca.is_some(),
                    locked,
                    custom,
                    targets,
                    scroll[1],
                );
            });
        });
    let preparations = ca.zip(cb).filter(|(a, b)| {
        matches!(a.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
            && matches!(b.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
            && !chem_sim::is_reacting(&a.solution, &db.reactions)
            && !chem_sim::is_reacting(&b.solution, &db.reactions)
            && !db
                .reactions
                .activate_agitation(&a.solution, &b.solution)
                .is_empty()
    });
    panel.spawn(wrap_row()).with_children(|buttons| {
        for (direction, title) in [
            (AgitateDirection::AToB, "Agitate A -> B"),
            (AgitateDirection::BToA, "Agitate B -> A"),
            (AgitateDirection::ToMixer, "Agitate to Mixer"),
        ] {
            let available = !locked
                && preparations.is_some_and(|(a, b)| match direction {
                    AgitateDirection::AToB => {
                        a.solution.total_volume().is_positive()
                            && b.solution.available_volume() >= a.solution.total_volume()
                    }
                    AgitateDirection::BToA => {
                        b.solution.total_volume().is_positive()
                            && a.solution.available_volume() >= b.solution.total_volume()
                    }
                    AgitateDirection::ToMixer => buffer.is_some_and(|buffer| {
                        buffer.0.is_empty()
                            && buffer.0.available_volume()
                                >= a.solution.total_volume() + b.solution.total_volume()
                    }),
                });
            if available {
                buttons.spawn(styled_button(
                    title,
                    PanelAction::Agitate(direction),
                    ButtonTone::Primary,
                ));
            } else {
                buttons
                    .spawn((
                        Node {
                            padding: UiRect::all(px(9)),
                            ..default()
                        },
                        BackgroundColor(SECTION_BG),
                    ))
                    .with_children(|b| {
                        b.spawn(label(title, 13.0, TEXT_DIM));
                    });
            }
        }
    });
    if let Some(run) = agitation {
        panel.spawn(label(
            format!(
                "{}   {:.0}%   {:.1}s remaining",
                run.direction.label(),
                run.progress() * 100.0,
                run.remaining_secs()
            ),
            13.0,
            GOOD_TEXT,
        ));
    }
    panel
        .spawn((
            Node {
                width: percent(100),
                column_gap: px(16),
                padding: UiRect::top(px(12)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|bottom| {
            bottom.spawn(column(34.0)).with_children(|chamber| {
                chamber.spawn(label(
                    "MIXING CHAMBER",
                    13.0,
                    section_title_color(MachineKind::MixingChamber),
                ));
                chamber.spawn(row()).with_children(|preview| {
                    beaker_preview_sized(preview, Some(machine), 58.0, 78.0);
                    preview
                        .spawn(column(65.0))
                        .with_children(|p| readings(p, buffer.map(|b| &b.0), Some(machine)));
                });
                if let Some(run) =
                    agitation.filter(|run| run.direction == AgitateDirection::ToMixer)
                {
                    chamber.spawn(label(
                        format!("Agitating {:.0}%", run.progress() * 100.0),
                        13.0,
                        GOOD_TEXT,
                    ));
                }
            });
            bottom.spawn(column(37.0)).with_children(|packages| {
                packages.spawn(label(
                    "PACKAGE",
                    13.0,
                    section_title_color(MachineKind::MixingChamber),
                ));
                packages
                    .spawn((
                        list(200.0),
                        ScrollPosition(Vec2::new(0.0, scroll[3])),
                        ScrollPane,
                        ScrollArea(3),
                    ))
                    .with_children(|options| {
                        options.spawn(wrap_row()).with_children(|grid| {
                            for kind in [
                                ContainerKind::Pill,
                                ContainerKind::Bottle,
                                ContainerKind::Syringe,
                                ContainerKind::Patch,
                                ContainerKind::SprayBottle,
                                ContainerKind::ChemicalCharge5,
                                ContainerKind::ChemicalCharge10,
                                ContainerKind::ChemicalCharge20,
                                ContainerKind::SmokeProjector,
                            ] {
                                let mut option = grid.spawn(styled_button(
                                    format!("{} ({})", kind.label(), kind.capacity()),
                                    PanelAction::Package(kind),
                                    ButtonTone::Choice,
                                ));
                                if draft.kind == kind {
                                    option.insert(Selected);
                                }
                            }
                        });
                    });
            });
            bottom.spawn(column(29.0)).with_children(|output| {
                output.spawn(styled_button(
                    "Label",
                    PanelAction::FocusPackageLabel,
                    ButtonTone::Utility,
                ));
                let auto = buffer.map_or(String::new(), |b| {
                    crate::machines::automatic_label(&b.0, db)
                });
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
                            height: px(130),
                            padding: UiRect::all(px(10)),
                            border: UiRect::all(px(1)),
                            overflow: Overflow::scroll_y(),
                            ..default()
                        },
                        BackgroundColor(PANEL_BG),
                        BorderColor::all(if draft.editing { LABEL_INK } else { TEXT_DIM }),
                        PreserveButtonBackground,
                        PanelAction::FocusPackageLabel,
                        ScrollPosition(Vec2::new(0.0, scroll[4])),
                        ScrollPane,
                        ScrollArea(4),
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
                let amount = buffer.map_or(Units::ZERO, |b| {
                    b.0.total_volume().min(draft.kind.capacity())
                });
                output.spawn(label(
                    format!("{}  |  {}", draft.kind.label(), amount),
                    13.0,
                    TEXT,
                ));
                let valid = !locked
                    && (amount.is_positive()
                        && (draft.kind.charge_fuse().is_none()
                            || buffer.is_some_and(|b| {
                                b.0.iter()
                                    .any(|(r, _)| db.reagents.get(r).explosive.is_some())
                            })));
                if valid {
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
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|contents| {
            chamber_contents(
                contents,
                db,
                buffer.map(|b| &b.0),
                locked,
                custom,
                targets,
                [ca.is_some(), cb.is_some()],
                scroll[2],
            );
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
            .spawn((Machine::new(MachineKind::MixingChamber), Buffer(solution)))
            .id();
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
    fn send_to_choices_pour_where_they_say() {
        use MachineSlot::*;
        let (r, n) = (ReagentId(0), Units::ONE);
        assert!(matches!(
            transfer(r, n, A, C),
            PanelAction::ToBuffer(_, _, A)
        ));
        assert!(matches!(
            transfer(r, n, B, A),
            PanelAction::ToOtherBeaker(_, _, B)
        ));
        assert!(matches!(
            transfer(r, n, C, B),
            PanelAction::ToContainer(_, _, B)
        ));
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
        app.world_mut()
            .get_mut::<Buffer>(machine)
            .unwrap()
            .0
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
