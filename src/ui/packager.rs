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
    /// How much of the vessel each package takes, capped at the form's own
    /// capacity. Starts at the biggest step, which fills every form.
    pub amount: Units,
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
            amount: Units::whole(TRANSFER_STEPS[TRANSFER_STEPS.len() - 1]),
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
    modes: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    mut draft: ResMut<PackagingDraft>,
    mut amount: ResMut<AmountDraft>,
    mut set_amount: MessageWriter<crate::machines::SetDispenseAmount>,
    mut previous: Local<Option<(Entity, u64)>>,
) {
    use crate::local_input::text_entry::Target;
    let operating = modes.iter().find_map(|(actor, mode)| {
        let machine = mode.claimed_machine()?;
        Some((machine, machines.get(machine).ok()?.operator_turn(actor)?))
    });
    let claimed = operating.map(|(machine, _)| machine);
    if *previous != operating {
        let nonce = draft.nonce;
        *draft = PackagingDraft { nonce, ..default() };
        *amount = AmountDraft::default();
        *previous = operating;
    }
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
                            turn: operating.map_or(0, |(_, turn)| turn),
                            amount: units,
                        });
                    } else if machine_is_packager(machine) {
                        draft.amount = units;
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

/// The main line's fixed height: tall enough for the slot's glass and its
/// three buttons, fixed so nothing below it moves as the contents change.
const LINE_HEIGHT: f32 = 248.0;
/// Width of a form tile's restock button.
const RESTOCK_WIDTH: f32 = 30.0;

/// One station on the main line, titled, on the section background.
pub(super) fn station(
    parent: &mut ChildSpawnerCommands,
    node: Node,
    title: impl Bundle,
    build: impl FnOnce(&mut ChildSpawnerCommands),
) {
    parent
        .spawn((
            Node {
                min_width: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                border_radius: BorderRadius::all(px(6)),
                ..node
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|column| {
            column.spawn(title);
            build(column);
        });
}

/// A station's title, and how full its container is on the right.
fn header(title: String, color: Color, solution: Option<&chem_sim::Solution>) -> impl Bundle {
    (
        Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            ..default()
        },
        children![
            label(title, 13.0, color),
            label(
                solution.map_or(String::new(), |s| format!(
                    "{} / {}",
                    s.total_volume(),
                    s.max_volume()
                )),
                13.0,
                TEXT,
            ),
        ],
    )
}

/// A button spanning its column.
fn wide() -> Node {
    Node {
        width: percent(100),
        margin: UiRect::ZERO,
        ..machine_button_node()
    }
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

/// The metered volumes both the ChemMaster and the packager offer.
pub(super) const TRANSFER_STEPS: [i32; 5] = [1, 5, 10, 25, 50];

pub(super) fn trays(
    panel: &mut ChildSpawnerCommands,
    active: Option<Entity>,
    staged: Option<(Entity, &Container)>,
    output: Option<(Entity, &Container)>,
    filling: bool,
) {
    panel.spawn(wrap_row()).with_children(|row| {
        row.spawn(wrap_row()).with_children(|next| {
            next.spawn(label(
                "Staging",
                13.0,
                section_title_color(MachineKind::Packager),
            ));
            if let Some((item, vessel)) = staged {
                next.spawn(label(vessel.kind.label(), 13.0, TEXT));
                next.spawn(styled_button(
                    if active.is_some() {
                        "Swap into active slot"
                    } else {
                        "Use next beaker"
                    },
                    PanelAction::UseNextBeaker(item, active),
                    ButtonTone::Utility,
                ));
                next.spawn(styled_button(
                    "Remove",
                    PanelAction::Eject(MachineSlot::B),
                    ButtonTone::Utility,
                ));
            } else {
                next.spawn(label("Empty", 13.0, TEXT_DIM));
            }
        });
        row.spawn(wrap_row()).with_children(|bay| {
            bay.spawn(label(
                "Output",
                13.0,
                section_title_color(MachineKind::Packager),
            ));
            if let Some((_, product)) = output {
                bay.spawn(label(product.kind.label(), 13.0, GOOD_TEXT));
                bay.spawn(styled_button(
                    "Collect",
                    PanelAction::Eject(MachineSlot::C),
                    ButtonTone::Primary,
                ));
            } else if filling {
                bay.spawn(label("Filling", 13.0, GOOD_TEXT));
            } else {
                bay.spawn(label("Empty", 13.0, TEXT_DIM));
            }
        });
    });
}

/// The step buttons, then a Custom box that shows `selected` when it is not
/// one of the steps.
pub(super) fn amount_steps(
    row: &mut ChildSpawnerCommands,
    draft: &AmountDraft,
    selected: Units,
    action: impl Fn(Units) -> PanelAction,
) {
    for step in TRANSFER_STEPS {
        let units = Units::whole(step);
        let mut button = row.spawn(styled_button(
            format!("{step}u"),
            action(units),
            ButtonTone::Choice,
        ));
        if units == selected {
            button.insert(Selected);
        }
    }
    let custom = !TRANSFER_STEPS
        .iter()
        .any(|step| Units::whole(*step) == selected);
    amount_field(
        row,
        draft,
        if custom {
            selected.to_string()
        } else {
            "Custom".into()
        },
        custom,
    );
}

/// The machine as it stands, left to right: the slot, the vessel the slot
/// pours into and fills from, and the package the vessel fills. The forms in
/// stock sit underneath. Sized to fit the docked panel without scrolling.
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
    station_data: Option<&StationData>,
) {
    let title = section_title_color(MachineKind::Packager);
    panel
        .spawn(Node {
            width: percent(100),
            height: px(LINE_HEIGHT),
            flex_shrink: 0.0,
            column_gap: px(10),
            ..default()
        })
        .with_children(|line| {
            slot(line, icons, beaker, loaded, vessel, title);
            vessel_station(line, db, draft.machine, vessel, scroll, title);
            package_station(line, db, icons, vessel, stock, draft, amount_draft, title);
        });
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|grid| {
            for kind in crate::machines::packaging::FORMS {
                let restock = draft.restock.as_ref().filter(|r| r.form == kind);
                form_tile(
                    grid,
                    icons,
                    kind,
                    stock.map_or(0, |s| s.count(kind)),
                    draft.kind == kind,
                    restock,
                    shift,
                    station_data,
                );
            }
        });
}

/// Whatever container is loaded. A beaker usually pours in; anything else -
/// a water gun, a sprayer, a bottle - is usually there to be filled, so that
/// way round is the bright button. Empty, it shows faint outlines of both.
fn slot(
    line: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    beaker: Option<Entity>,
    loaded: Option<&Container>,
    vessel: Option<&chem_sim::Solution>,
    title: Color,
) {
    let glassware =
        |kind: ContainerKind| matches!(kind, ContainerKind::Beaker | ContainerKind::LargeBeaker);
    let node = Node {
        width: px(220),
        flex_shrink: 0.0,
        ..default()
    };
    let heading = header(
        loaded.map_or("SLOT".into(), |c| c.kind.label().to_uppercase()),
        title,
        loaded.map(|c| &c.solution),
    );
    station(line, node, heading, |p| {
        // A fixed stage, so loading or swapping never moves the buttons.
        p.spawn(Node {
            width: percent(100),
            height: px(86),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .with_children(|stage| match loaded {
            Some(glass) if glassware(glass.kind) => beaker_preview_sized(stage, beaker, 54.0, 60.0),
            Some(glass) => {
                stage.spawn(portrait(icons, ItemArt::Container(glass.kind), 108.0, 81.0));
            }
            None => {
                for kind in [
                    ContainerKind::Beaker,
                    ContainerKind::WaterGun,
                    ContainerKind::SprayBottle,
                ] {
                    stage.spawn((
                        ImageNode {
                            image: icons.items.image(ItemArt::Container(kind)),
                            color: Color::srgba(1.0, 1.0, 1.0, 0.3),
                            ..default()
                        },
                        Node {
                            width: px(56),
                            height: px(42),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                }
            }
        });
        let room = |s: &chem_sim::Solution| s.available_volume().is_positive();
        let tone = |ready: bool, main: bool| match (ready, main) {
            (false, _) => ButtonTone::Disabled,
            (true, true) => ButtonTone::Primary,
            (true, false) => ButtonTone::Utility,
        };
        let pours_in = loaded.is_none_or(|c| glassware(c.kind));
        p.spawn(styled_button_with_node(
            "Pour into vessel →",
            PanelAction::PackagerPour(true),
            tone(
                loaded.is_some_and(|c| !c.solution.is_empty()) && vessel.is_some_and(room),
                pours_in,
            ),
            wide(),
        ));
        p.spawn(styled_button_with_node(
            loaded.map_or("← Fill".into(), |c| format!("← Fill {}", c.kind.label())),
            PanelAction::PackagerPour(false),
            tone(
                vessel.is_some_and(|s| !s.is_empty()) && loaded.is_some_and(|c| room(&c.solution)),
                !pours_in,
            ),
            wide(),
        ));
        p.spawn(styled_button_with_node(
            "Eject",
            PanelAction::Eject(MachineSlot::A),
            if loaded.is_some() {
                ButtonTone::Utility
            } else {
                ButtonTone::Disabled
            },
            wide(),
        ));
    });
}

/// What every package is poured from: how full, its pH and temperature, and
/// one row per reagent.
fn vessel_station(
    line: &mut ChildSpawnerCommands,
    db: &ChemDb,
    machine: Option<Entity>,
    vessel: Option<&chem_sim::Solution>,
    scroll: f32,
    title: Color,
) {
    let node = Node {
        flex_grow: 1.0,
        ..default()
    };
    let filled = vessel.filter(|s| !s.is_empty());
    station(line, node, header("VESSEL".into(), title, vessel), |p| {
        // Always there, so the list below never shifts when the vessel fills.
        let mut reading = p.spawn(label(
            filled.map_or(String::new(), ph_and_temperature),
            13.0,
            TEXT_SECONDARY,
        ));
        reading.insert(Node {
            min_height: px(17),
            ..default()
        });
        if let (Some(machine), Some(_)) = (machine, filled) {
            reading.insert(LiveReadout(machine));
        }
        p.spawn((
            Node {
                width: percent(100),
                flex_grow: 1.0,
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(INSET_BG),
            ScrollPosition(Vec2::new(0.0, scroll)),
            ScrollPane,
            ScrollArea(0),
        ))
        .with_children(|list| {
            let Some(solution) = filled else {
                list.spawn(label("Empty", 13.0, TEXT_DIM));
                return;
            };
            for (reagent, amount) in solution.iter() {
                let definition = db.reagents.get(reagent);
                let [r, g, b] = definition.color;
                list.spawn((
                    Node {
                        width: percent(100),
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    children![
                        swatch_chip(Color::srgb(r, g, b)),
                        (
                            label(definition.name.clone(), 14.0, TEXT),
                            Node {
                                flex_grow: 1.0,
                                ..default()
                            },
                        ),
                        label(amount.to_string(), 14.0, BOOK_ACCENT),
                        (
                            label(
                                format!("{:.0}%", solution.purity_of(reagent) * 100.0),
                                13.0,
                                TEXT_DIM,
                            ),
                            Node {
                                min_width: px(38),
                                ..default()
                            },
                            TextLayout {
                                justify: Justify::Right,
                                ..default()
                            },
                        ),
                    ],
                ));
            }
        });
        if filled.is_some() {
            hold_to_empty(p, "Empty vessel", MachineSlot::A);
        } else {
            p.spawn(styled_button(
                "Empty vessel",
                PanelAction::Empty(MachineSlot::A),
                ButtonTone::Disabled,
            ));
        }
    });
}

/// The chosen form, Package, the label and how much each takes. Package sits
/// high, so it is in view at any UI scale, and never moves: when it cannot
/// run it greys out and says why.
#[allow(clippy::too_many_arguments)]
fn package_station(
    line: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    vessel: Option<&chem_sim::Solution>,
    stock: Option<&crate::machines::ContainerStock>,
    draft: &PackagingDraft,
    amount_draft: &AmountDraft,
    title: Color,
) {
    let kind = draft.kind;
    let count = stock.map_or(0, |s| s.count(kind));
    let node = Node {
        width: px(330),
        flex_shrink: 0.0,
        ..default()
    };
    station(line, node, label("PACKAGE", 13.0, title), |p| {
        p.spawn(row()).with_children(|chosen| {
            chosen.spawn(portrait(icons, ItemArt::Container(kind), 48.0, 36.0));
            chosen.spawn(label(kind.label(), 16.0, TEXT));
            chosen.spawn(label(format!("x{count}"), 13.0, stock_color(count)));
        });
        let fill = draft.amount.min(kind.capacity());
        let amount = vessel.map_or(Units::ZERO, |s| s.total_volume().min(fill));
        let explosive = vessel.is_some_and(|s| {
            s.iter()
                .any(|(r, _)| db.reagents.get(r).explosive.is_some())
        });
        let blocked = if !amount.is_positive() {
            Some("Vessel empty".to_string())
        } else if count == 0 {
            Some(format!("No {} in stock", kind.label()))
        } else if kind.charge_fuse().is_some() && !explosive {
            Some("Needs an explosive".to_string())
        } else {
            None
        };
        let tone = if blocked.is_some() {
            ButtonTone::Disabled
        } else {
            ButtonTone::Primary
        };
        let mut node = wide();
        node.padding = UiRect::axes(px(11), px(9));
        p.spawn(styled_button_with_node(
            blocked.unwrap_or_else(|| "Package".into()),
            PanelAction::FinishPackage,
            tone,
            node,
        ));
        let auto = vessel.map_or(String::new(), |s| crate::machines::automatic_label(s, db));
        let shown = if draft.editing {
            let mut text = draft.text.clone();
            text.insert(draft.cursor.min(text.len()), '|');
            text
        } else if !draft.text.is_empty() {
            draft.text.clone()
        } else if auto.is_empty() {
            "Unlabelled".into()
        } else {
            auto
        };
        p.spawn((
            Button,
            Node {
                width: percent(100),
                height: px(46),
                flex_shrink: 0.0,
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(PANEL_BG),
            BorderColor::all(if draft.editing { LABEL_INK } else { TEXT_DIM }),
            PreserveButtonBackground,
            PanelAction::FocusPackageLabel,
            accessibility_label(format!("Label: {shown}"), Role::Button),
        ))
        .with_children(|field| {
            field.spawn((
                label(
                    shown,
                    14.0,
                    if draft.text.is_empty() && !draft.editing {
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
        p.spawn(wrap_row()).with_children(|row| {
            amount_steps(row, amount_draft, draft.amount, PanelAction::PackageAmount);
            row.spawn((
                label(format!("{amount} each"), 13.0, BOOK_ACCENT),
                Node {
                    margin: UiRect::left(px(4)),
                    ..default()
                },
            ));
        });
    });
}

fn stock_color(count: u32) -> Color {
    if count == 0 {
        ERROR_TEXT
    } else {
        TEXT_SECONDARY
    }
}

/// One form in stock: click it to package into it; `+` opens its restock bar
/// over the tile, so the tile never changes size.
#[allow(clippy::too_many_arguments)]
fn form_tile(
    grid: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    kind: ContainerKind,
    count: u32,
    selected: bool,
    restock: Option<&RestockDraft>,
    shift: &Shift,
    station_data: Option<&StationData>,
) {
    let (face, edge) = button_colors(ButtonTone::Choice, Interaction::None, selected);
    grid.spawn(Node {
        flex_basis: percent(18),
        flex_grow: 1.0,
        height: px(58),
        ..default()
    })
    .with_children(|tile| {
        let mut select = tile.spawn((
            Button,
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                align_items: AlignItems::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(6), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::left(px(6)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(face),
            BorderColor::all(edge),
            ButtonTone::Choice,
            PanelAction::Package(kind),
            TooltipSource::new(
                kind.label(),
                format!(
                    "{} capacity. {count} empty containers in stock.{}",
                    kind.capacity(),
                    kind.charge_fuse().map_or(String::new(), |fuse| {
                        format!(" {fuse:.0}s fuse; requires an explosive payload.")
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
        select.with_children(|face| {
            face.spawn(portrait(icons, ItemArt::Container(kind), 44.0, 33.0));
            face.spawn(Node {
                flex_direction: FlexDirection::Column,
                min_width: px(0),
                ..default()
            })
            .with_children(|text| {
                text.spawn(label(
                    kind.label(),
                    13.0,
                    if count == 0 { TEXT_DIM } else { TEXT },
                ));
                text.spawn(row()).with_children(|facts| {
                    facts.spawn(label(
                        kind.capacity().to_string(),
                        11.0,
                        section_title_color(MachineKind::Packager),
                    ));
                    facts.spawn(label(format!("x{count}"), 11.0, stock_color(count)));
                });
            });
        });
        let each = station_data.and_then(|station| {
            NpcRequisitionKind::SatoCarton(kind, 1).price(shift, station, None)
        });
        let mut open = tile.spawn(styled_button_with_node(
            "+",
            PanelAction::Restock(kind),
            ButtonTone::Utility,
            Node {
                width: px(RESTOCK_WIDTH),
                padding: UiRect::ZERO,
                margin: UiRect::ZERO,
                border_radius: BorderRadius::right(px(6)),
                ..machine_button_node()
            },
        ));
        open.insert((
            TooltipSource::new(
                format!("Restock {}", kind.label()),
                each.map_or(String::new(), |price| format!("{price} cr each.")),
            ),
            accessibility_label(format!("Restock {}", kind.label()), Role::Button),
        ));
        if restock.is_some() {
            open.insert(Selected);
        }
        if let (Some(restock), Some(station_data)) = (restock, station_data) {
            restock_menu(tile, restock, shift, station_data);
        }
    });
}

/// How many empties to order, what Miner Sato charges for them, and Buy:
/// laid over a form tile. Bought empties go straight onto its shelves.
fn restock_menu(
    tile: &mut ChildSpawnerCommands,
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
    tile.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            right: px(RESTOCK_WIDTH),
            top: px(0),
            bottom: px(0),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceEvenly,
            column_gap: px(4),
            padding: UiRect::axes(px(4), px(0)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::left(px(6)),
            ..default()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(BUTTON_ACTIVE_BORDER),
        // Clicks on the bar's background must not select the form beneath.
        bevy::ui::FocusPolicy::Block,
    ))
    .with_children(|menu| {
        menu.spawn((
            Button,
            Node {
                min_width: px(44),
                padding: UiRect::axes(px(6), px(4)),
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
                14.0,
                if restock.editing { LABEL_INK } else { TEXT },
            ));
        });
        menu.spawn(label(
            price.map_or("- cr".into(), |price| format!("{price} cr")),
            13.0,
            if affordable { TEXT } else { TEXT_DIM },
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
                padding: UiRect::axes(px(9), px(4)),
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
        app.world_mut()
            .get_mut::<Machine>(machine)
            .unwrap()
            .in_use_by = Some(player);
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
    /// Duplicate components in a spawn tuple pass every check and then panic
    /// when the panel is drawn, so build it in each state it has.
    #[test]
    fn panel_spawns_in_every_state_without_panicking() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            ImagePlugin::default(),
        ))
        .init_resource::<BookIconAssets>();
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let station = StationData {
            crew: Vec::new(),
            config: ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap(),
        };
        let shift = Shift::default();
        let stock = crate::machines::ContainerStock::starting();
        let mut vessel = chem_sim::Solution::new(Units::whole(100));
        let _ = vessel.add(db.reagent("kelotane"), Units::whole(40));
        let empty = chem_sim::Solution::new(Units::whole(100));
        let mut beaker = Container::new(ContainerKind::LargeBeaker);
        let _ = beaker.solution.add(db.reagent("water"), Units::whole(20));
        let gun = Container::new(ContainerKind::WaterGun);
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let icons = app.world().resource::<BookIconAssets>();
            let mut commands = Commands::new(&mut queue, app.world());
            commands.spawn(Node::default()).with_children(|panel| {
                for loaded in [None, Some(&beaker), Some(&gun)] {
                    for solution in [&empty, &vessel] {
                        for kind in crate::machines::packaging::FORMS {
                            let draft = PackagingDraft {
                                kind,
                                editing: kind == ContainerKind::Pill,
                                // A step, and a custom amount off the steps.
                                amount: if kind == ContainerKind::Bottle {
                                    Units::from_raw(240)
                                } else {
                                    Units::whole(10)
                                },
                                restock: Some(RestockDraft {
                                    form: kind,
                                    text: "3".into(),
                                    cursor: 1,
                                    editing: true,
                                }),
                                ..default()
                            };
                            body(
                                panel,
                                &db,
                                icons,
                                loaded.map(|_| Entity::PLACEHOLDER),
                                loaded,
                                Some(solution),
                                Some(&stock),
                                &draft,
                                &AmountDraft::default(),
                                0.0,
                                &shift,
                                Some(&station),
                            );
                        }
                    }
                }
            });
        }
        // The spawn is deferred, so the duplicate-component panic fires here.
        queue.apply(app.world_mut());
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
