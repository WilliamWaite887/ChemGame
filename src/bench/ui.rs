//! Screen-space instruments surround the live apparatus; inventory stays docked.
use super::*;
use crate::local_input::text_entry::{Outcome, Target, TextEntry};
use crate::player::LocalPlayer;
use crate::ui::{
    label, ButtonTone, GOOD_TEXT, INSET_BG, LABEL_INK, PANEL_BG, TEXT, TEXT_DIM, TEXT_SECONDARY,
};

pub(super) struct BenchUiPlugin;
impl Plugin for BenchUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BenchNumberDraft>()
            .init_resource::<Settings>()
            .init_resource::<crate::ui::BookView>()
            .add_plugins(crate::ui::BenchInventoryPlugin)
            .add_systems(
                Update,
                (draw, update_contents, clicks, edit_numbers, readouts)
                    .chain()
                    .in_set(BenchUiUpdate)
                    .run_if(in_state(AppState::Playing)),
            );
    }
}
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BenchUiUpdate;

#[derive(Resource, Default)]
pub(crate) struct BenchNumberDraft {
    pub bench: Option<Entity>,
    pub field: u8,
    pub text: String,
    pub editing: bool,
}
#[derive(Resource)]
struct Settings {
    rate: [f32; 2],
    target: [Option<Units>; 2],
    temperature: f32,
    collection: Units,
    nonce: u64,
    seen: [u64; 11],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            rate: [2.0; 2],
            target: [None; 2],
            temperature: 330.0,
            collection: Units::whole(10),
            nonce: 0,
            seen: [0; 11],
        }
    }
}
#[derive(Component)]
pub(super) struct Root;
#[derive(Component)]
struct Readout(BenchSocket);
#[derive(Component)]
struct Status(BenchSocket);
#[derive(Component)]
pub(super) struct Contents {
    socket: BenchSocket,
    shown: Option<ContentsReading>,
}
#[derive(PartialEq, Eq)]
struct ContentsReading {
    loaded: bool,
    reagents: Vec<(chem_sim::ReagentId, Units, u16)>,
}
#[derive(Component)]
pub(super) struct ReagentName;
#[derive(Component)]
struct Number(u8);
#[derive(Component, Clone)]
enum Action {
    Load(BenchSocket),
    Eject(BenchSocket),
    Feed(u8),
    Thermal,
    Buffer(bool),
    Collect,
    Dump,
    Number(u8),
    Book,
    Close,
}

#[derive(Component, Clone, Copy)]
pub(super) struct StationCard(pub BenchSocket);
#[derive(Component)]
pub(super) struct UtilityBar;
#[derive(Component)]
pub(super) struct InventoryDock;
#[derive(Component, Clone, Copy)]
pub(super) struct Connector(pub BenchSocket, pub u8);
#[derive(Component)]
struct BookButton;

fn styled_button<A: Component>(
    text: impl Into<String>,
    action: A,
    tone: ButtonTone,
) -> impl Bundle {
    let mut node = crate::ui::machine_button_node();
    node.padding = UiRect::axes(px(8), px(3));
    node.margin = UiRect::all(px(1));
    node.min_height = px(28);
    crate::ui::styled_button_with_node(text, action, tone, node)
}

fn load_caption(socket: BenchSocket, occupied: bool) -> &'static str {
    if socket.fixed().is_some() {
        "Pour"
    } else if occupied {
        "Swap"
    } else {
        "Load"
    }
}

fn feed_caption(running: bool) -> &'static str {
    if running {
        "Stop feed"
    } else {
        "Open feed"
    }
}

type FocusLayout = (
    Option<chem_sim::ReactionId>,
    Option<chem_sim::ReactionId>,
    Option<chem_sim::ReactionId>,
);

#[allow(clippy::too_many_arguments)]
fn draw(
    mut commands: Commands,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    benches: Query<&BenchState>,
    roots: Query<Entity, With<Root>>,
    mut previous: Local<Option<(Entity, [bool; 4], FocusLayout)>>,
    mut settings: ResMut<Settings>,
    db: Option<Res<ChemDb>>,
    focus: Option<Res<crate::recipe_focus::FocusEvaluation>>,
) {
    let bench = modes.iter().next().and_then(|m| {
        if let InteractionMode::UsingMachine(e) = m {
            benches.contains(*e).then_some(*e)
        } else {
            None
        }
    });
    let evaluation = focus.as_deref().and_then(|focus| focus.0.as_ref());
    // The focus card's layout, as the machine panel signature tracks it: its
    // readings are patched in place, so only a new step rebuilds the bench.
    let layout = evaluation.map_or((None, None, None), |e| {
        (Some(e.root), Some(e.step()), e.unknown)
    });
    let key = bench.and_then(|e| benches.get(e).ok().map(|s| (e, s.modules, layout)));
    if *previous == key {
        return;
    }
    *previous = key;
    for e in &roots {
        commands.entity(e).despawn();
    }
    let Some(bench) = bench else { return };
    let state = benches.get(bench).unwrap();
    for i in 0..2 {
        settings.rate[i] = state.feeds[i].rate;
        settings.target[i] = state.feeds[i].target;
    }
    settings.temperature = state.temperature;
    settings.collection = state.collection.target.unwrap_or(Units::whole(10));
    settings.seen = state.revisions;
    let accent = crate::ui::section_title_color(MachineKind::SynthesisBench);
    commands
        .spawn((
            Root,
            crate::menu::NavigationScope(10),
            GlobalZIndex(30),
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|root| {
            root.spawn((
                UtilityBar,
                crate::ui::projected::AvoidProjected,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(16),
                    top: px(12),
                    width: px(760),
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(PANEL_BG),
                BorderColor::all(accent.with_alpha(0.65)),
            ))
            .with_children(|bar| {
                bar.spawn(Node {
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    row_gap: px(2),
                    ..default()
                })
                .with_children(|header| {
                    match (evaluation, db.as_deref()) {
                        (Some(evaluation), Some(db)) => {
                            crate::ui::focus_card::strip(header, db, evaluation)
                        }
                        _ => {
                            header.spawn(label("SYNTHESIS BENCH", 17.0, accent));
                        }
                    }
                    header.spawn((
                        styled_button("Full book", Action::Book, ButtonTone::Utility),
                        BookButton,
                    ));

                    header.spawn(styled_button(
                        "Close  (Esc)",
                        Action::Close,
                        ButtonTone::Utility,
                    ));
                });
            });
            for socket in BenchSocket::ALL {
                for segment in 0..3 {
                    root.spawn((
                        Connector(socket, segment),
                        Pickable::IGNORE,
                        Node {
                            position_type: PositionType::Absolute,
                            ..default()
                        },
                        BackgroundColor(accent.with_alpha(0.55)),
                    ));
                }
                dock_card(root, socket, state, accent);
            }
            root.spawn((
                InventoryDock,
                crate::ui::projected::AvoidProjected,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(16),
                    bottom: px(12),
                    width: px(728),
                    padding: UiRect::all(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    ..default()
                },
                BackgroundColor(PANEL_BG),
                BorderColor::all(accent.with_alpha(0.65)),
            ))
            .with_children(|dock| {
                dock.spawn(crate::ui::bench_inventory_footer())
                    .insert(Node {
                        min_width: px(0),
                        flex_basis: px(0),
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                        ..default()
                    });
            });
        });
}

fn control_row() -> Node {
    Node {
        flex_wrap: FlexWrap::Wrap,
        align_items: AlignItems::Center,
        column_gap: px(2),
        ..default()
    }
}

fn number(parent: &mut ChildSpawnerCommands, field: u8, text: &str, enabled: bool) {
    parent.spawn((
        styled_button(
            text,
            Action::Number(field),
            if enabled {
                ButtonTone::Choice
            } else {
                ButtonTone::Disabled
            },
        ),
        Number(field),
    ));
}

fn dock_card(
    parent: &mut ChildSpawnerCommands,
    socket: BenchSocket,
    state: &BenchState,
    accent: Color,
) {
    parent
        .spawn((
            StationCard(socket),
            crate::ui::projected::AvoidProjected,
            Node {
                position_type: PositionType::Absolute,
                width: px(if socket == BenchSocket::Reaction {
                    390
                } else {
                    260
                }),
                min_width: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
                padding: UiRect::all(px(8)),
                border: UiRect::top(px(2)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(INSET_BG),
            BorderColor::all(accent.with_alpha(0.6)),
        ))
        .with_children(|card| {
            card.spawn(label(
                if socket == BenchSocket::Reaction {
                    "REACTION · FIXED".to_string()
                } else {
                    socket.label().to_uppercase()
                },
                16.0,
                accent,
            ));
            card.spawn((
                Readout(socket),
                label("", 14.0, TEXT_SECONDARY),
                Node {
                    min_height: px(36),
                    ..default()
                },
            ));
            card.spawn((
                Contents {
                    socket,
                    shown: None,
                },
                crate::ui::ScrollPane,
                ScrollPosition::default(),
                Node {
                    width: percent(100),
                    height: px(66),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
            ));
            card.spawn((
                Status(socket),
                label("", 13.0, TEXT_SECONDARY),
                Node {
                    min_height: px(18),
                    ..default()
                },
            ));
            card.spawn(control_row()).with_children(|actions| {
                actions.spawn(styled_button(
                    load_caption(socket, false),
                    Action::Load(socket),
                    ButtonTone::Disabled,
                ));
                if socket != BenchSocket::Reaction {
                    actions.spawn(styled_button(
                        "Eject",
                        Action::Eject(socket),
                        ButtonTone::Disabled,
                    ));
                }
            });
            match socket {
                BenchSocket::FeedA | BenchSocket::FeedB => {
                    let i = socket.index() as u8;
                    let pump = state.has(BenchModuleKind::DualFeed)
                        || (i == 0 && state.has(BenchModuleKind::DosingPump));
                    card.spawn(control_row()).with_children(|controls| {
                        controls.spawn(styled_button(
                            feed_caption(state.feeds[i as usize].running),
                            Action::Feed(i),
                            ButtonTone::Primary,
                        ));
                        number(controls, i, "Rate 2u/s", true);
                    });
                    if pump {
                        card.spawn(control_row()).with_children(|controls| {
                            number(controls, i + 2, "No cutoff", true);
                        });
                    }
                }
                BenchSocket::Reaction => {
                    let thermal = state.has(BenchModuleKind::HeatPlate)
                        || state.has(BenchModuleKind::CoolingCoil);
                    card.spawn(control_row()).with_children(|controls| {
                        number(controls, 4, "Target", thermal);
                        controls.spawn(styled_button(
                            "Heat off",
                            Action::Thermal,
                            ButtonTone::Disabled,
                        ));
                    });
                    card.spawn(control_row()).with_children(|controls| {
                        controls.spawn(styled_button(
                            "Acidic buffer -1 pH",
                            Action::Buffer(true),
                            ButtonTone::Choice,
                        ));
                        controls.spawn(styled_button(
                            "Basic buffer +1 pH",
                            Action::Buffer(false),
                            ButtonTone::Choice,
                        ));
                    });
                    // The catalyst bed sits beside the reactor, under the feeds.
                    // One clipped line: a bed listing several reagents must
                    // not re-wrap and grow the card while it runs.
                    card.spawn(Node {
                        width: percent(100),
                        height: px(18),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                        ..default()
                    })
                    .with_child((
                        Status(BenchSocket::Catalyst),
                        label("", 13.0, TEXT_SECONDARY),
                        TextLayout {
                            linebreak: bevy::text::LineBreak::NoWrap,
                            ..default()
                        },
                    ));
                    card.spawn(control_row()).with_children(|controls| {
                        controls.spawn(styled_button(
                            "Pour catalyst",
                            Action::Load(BenchSocket::Catalyst),
                            ButtonTone::Disabled,
                        ));
                        controls.spawn(styled_button(
                            "Dump catalyst",
                            Action::Dump,
                            ButtonTone::Disabled,
                        ));
                    });
                }
                BenchSocket::Catalyst => {}
                BenchSocket::Collection => {
                    card.spawn(control_row()).with_children(|controls| {
                        number(controls, 5, "10u", true);
                        controls.spawn(styled_button(
                            "Collect",
                            Action::Collect,
                            ButtonTone::Primary,
                        ));
                    });
                }
            }
        });
}

/// Only the non-interactive composition rows are rebuilt. Live chemistry must
/// not replace a focused valve, amount field, or scroll pane.
fn update_contents(
    mut commands: Commands,
    db: Res<ChemDb>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    liquids: Query<(&InBench, &Container)>,
    mut lists: Query<(Entity, &mut Contents, Option<&Children>)>,
) {
    let Some(bench) = modes
        .iter()
        .next()
        .and_then(InteractionMode::claimed_machine)
    else {
        return;
    };
    let accent = crate::ui::section_title_color(MachineKind::SynthesisBench);
    for (entity, mut list, children) in &mut lists {
        let liquid = liquids
            .iter()
            .find(|(s, _)| s.bench == bench && s.socket == list.socket);
        let next = liquid.map_or_else(
            || ContentsReading {
                loaded: false,
                reagents: Vec::new(),
            },
            |(_, c)| ContentsReading {
                loaded: true,
                reagents: c
                    .solution
                    .iter()
                    .map(|(id, u)| (id, u, (c.solution.purity_of(id) * 1000.0).round() as u16))
                    .collect(),
            },
        );
        if list.shown.as_ref() == Some(&next) {
            continue;
        }
        if let Some(children) = children {
            for child in children {
                commands.entity(*child).despawn();
            }
        }
        commands.entity(entity).with_children(|rows| {
            if next.loaded && next.reagents.is_empty() {
                rows.spawn(label("Empty", 15.0, TEXT_DIM));
            }
            for &(id, quantity, purity) in &next.reagents {
                let reagent = db.reagents.get(id);
                let [r, g, b] = reagent.color;
                rows.spawn(Node {
                    width: percent(100),
                    align_items: AlignItems::Start,
                    column_gap: px(6),
                    flex_shrink: 0.0,
                    ..default()
                })
                .with_children(|row| {
                    row.spawn(crate::ui::swatch_chip(Color::srgb(r, g, b)));
                    row.spawn((
                        label(reagent.name.clone(), 15.0, TEXT),
                        ReagentName,
                        TextLayout {
                            linebreak: bevy::text::LineBreak::WordOrCharacter,
                            ..default()
                        },
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            ..default()
                        },
                    ));
                    row.spawn((
                        label(quantity.to_string(), 15.0, accent),
                        Node {
                            flex_shrink: 0.0,
                            ..default()
                        },
                    ));
                    row.spawn((
                        label(
                            format!("{:.0}%", purity as f32 / 10.0),
                            12.0,
                            TEXT_SECONDARY,
                        ),
                        Node {
                            width: px(34),
                            flex_shrink: 0.0,
                            ..default()
                        },
                    ));
                });
            }
        });
        list.shown = Some(next);
    }
}

#[allow(clippy::too_many_arguments)]
fn clicks(
    buttons: Query<(&Interaction, &Action, Option<&crate::ui::ButtonTone>), Changed<Interaction>>,
    mut local_modes: Query<&mut InteractionMode, With<LocalPlayer>>,
    benches: Query<&BenchState>,
    mut settings: ResMut<Settings>,
    mut draft: ResMut<BenchNumberDraft>,
    mut carried: ResMut<crate::ui::BookView>,
    mut send: MessageWriter<BenchCommand>,
    mut leave: MessageWriter<crate::interaction::LeaveMachineRequested>,
) {
    let Some(bench) = local_modes.iter().next().and_then(|m| m.claimed_machine()) else {
        return;
    };
    let Ok(state) = benches.get(bench) else {
        return;
    };
    for (interaction, action, tone) in &buttons {
        if *interaction != Interaction::Pressed || tone == Some(&crate::ui::ButtonTone::Disabled) {
            continue;
        }
        let action = match *action {
            Action::Book => {
                for mut m in &mut local_modes {
                    *m = m.toggled_book();
                }
                continue;
            }
            Action::Close => {
                for mut mode in &mut local_modes {
                    *mode = InteractionMode::Roaming;
                }
                draft.editing = false;
                carried.held_slot = None;
                leave.write(crate::interaction::LeaveMachineRequested);
                continue;
            }
            Action::Number(field) => {
                draft.bench = Some(bench);
                draft.field = field;
                draft.editing = true;
                draft.text = match field {
                    0 | 1 => settings.rate[field as usize].to_string(),
                    2 | 3 => settings.target[field as usize - 2]
                        .map_or("0".to_string(), |t| t.as_f32().to_string()),
                    4 => settings.temperature.to_string(),
                    _ => settings.collection.as_f32().to_string(),
                };
                continue;
            }
            Action::Load(socket) => BenchAction::Load {
                socket,
                from: carried.held_slot.take(),
            },
            Action::Eject(s) => BenchAction::Eject(s),
            Action::Feed(index) => BenchAction::Feed {
                index,
                running: !state.feeds[index as usize].running,
                rate: settings.rate[index as usize],
                target: settings.target[index as usize],
            },
            Action::Thermal => BenchAction::Thermal {
                target: settings.temperature,
                powered: !state.powered,
            },
            Action::Buffer(acidic) => BenchAction::Buffer { acidic },
            Action::Collect => BenchAction::Collect(if state.collection.running {
                Units::ZERO
            } else {
                settings.collection
            }),
            Action::Dump => BenchAction::Dump,
        };
        settings.nonce = settings.nonce.wrapping_add(1);
        send.write(BenchCommand {
            bench,
            nonce: settings.nonce,
            revision: state.revisions[action.control()],
            action,
        });
    }
}

fn edit_numbers(
    mut draft: ResMut<BenchNumberDraft>,
    mut settings: ResMut<Settings>,
    mut editor: ResMut<TextEntry>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    benches: Query<&BenchState>,
    mut send: MessageWriter<BenchCommand>,
) {
    if !draft.editing {
        return;
    }
    let Some(bench) = draft.bench else { return };
    if !modes
        .iter()
        .next()
        .is_some_and(|m| matches!(m,InteractionMode::UsingMachine(e) if *e==bench))
    {
        draft.editing = false;
        return;
    }
    let field = draft.field;
    if let Some((_, Some(outcome))) =
        editor.apply(Target::BenchNumber(bench, field), &mut draft.text)
    {
        if outcome == Outcome::Submit {
            if let (Ok(n), Ok(state)) = (draft.text.parse::<f32>(), benches.get(bench)) {
                if n.is_finite() && n >= 0.0 {
                    match field {
                        0 | 1 => {
                            let i = field as usize;
                            let max = if state.has(BenchModuleKind::DualFeed)
                                || (i == 0 && state.has(BenchModuleKind::DosingPump))
                            {
                                4.0
                            } else {
                                2.0
                            };
                            settings.rate[i] = n.clamp(0.1, max);
                        }
                        2 | 3 => {
                            settings.target[field as usize - 2] =
                                (n > 0.0).then_some(Units::from_f64(n.min(100.0) as f64))
                        }
                        4 => {
                            let min = if state.has(BenchModuleKind::CoolingCoil) {
                                173.0
                            } else {
                                293.15
                            };
                            let max = if state.has(BenchModuleKind::HeatPlate) {
                                600.0
                            } else {
                                293.15
                            };
                            settings.temperature = n.clamp(min, max);
                        }
                        _ => settings.collection = Units::from_f64(n.clamp(0.01, 100.0) as f64),
                    }
                    let action = match field {
                        0..=3 => {
                            let index = if field < 2 { field } else { field - 2 };
                            state.feeds[index as usize]
                                .running
                                .then_some(BenchAction::Feed {
                                    index,
                                    running: true,
                                    rate: settings.rate[index as usize],
                                    target: settings.target[index as usize],
                                })
                        }
                        4 => Some(BenchAction::Thermal {
                            target: settings.temperature,
                            powered: state.powered,
                        }),
                        _ => state
                            .collection
                            .running
                            .then_some(BenchAction::Collect(settings.collection)),
                    };
                    if let Some(action) = action {
                        settings.nonce = settings.nonce.wrapping_add(1);
                        send.write(BenchCommand {
                            bench,
                            nonce: settings.nonce,
                            revision: state.revisions[action.control()],
                            action,
                        });
                    }
                }
            }
        }
        draft.editing = false;
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn readouts(
    db: Res<ChemDb>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    benches: Query<&BenchState>,
    carried: Res<crate::ui::BookView>,
    liquids: Query<(&InBench, &Container, Option<&BenchAgitation>)>,
    mut settings: ResMut<Settings>,
    mut texts: Query<(&Readout, &mut Text)>,
    numbers: Query<(&Number, &Children)>,
    mut captions: Query<&mut Text, (Without<Readout>, Without<Status>)>,
    mut statuses: Query<(&Status, &mut Text, &mut TextColor), Without<Readout>>,
    hands: Query<(Entity, &crate::containers::ActiveHand), With<LocalPlayer>>,
    inventory: Query<(&InventorySlot, Option<&Container>)>,
    book_buttons: Query<&Children, With<BookButton>>,
    bindings: Option<Res<crate::settings::Settings>>,
    instructions: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    mut buttons: Query<(&Action, &mut ButtonTone, &Children)>,
) {
    let Some(bench) = modes
        .iter()
        .next()
        .and_then(InteractionMode::claimed_machine)
    else {
        return;
    };
    let Ok(state) = benches.get(bench) else {
        return;
    };
    let vessel = |socket| {
        liquids
            .iter()
            .find(|(s, _, _)| s.bench == bench && s.socket == socket)
            .map(|(_, c, _)| c)
    };
    let reaction = vessel(BenchSocket::Reaction);
    let collection = vessel(BenchSocket::Collection);
    let thermal = state.has(BenchModuleKind::HeatPlate) || state.has(BenchModuleKind::CoolingCoil);
    let pump = |i| {
        state.has(BenchModuleKind::DualFeed) || (i == 0 && state.has(BenchModuleKind::DosingPump))
    };
    for i in 0..2 {
        if settings.seen[4 + i] != state.revisions[4 + i] {
            settings.rate[i] = state.feeds[i].rate;
            settings.target[i] = state.feeds[i].target;
            settings.seen[4 + i] = state.revisions[4 + i];
        }
    }
    if settings.seen[6] != state.revisions[6] {
        settings.temperature = state.temperature;
        settings.seen[6] = state.revisions[6];
    }
    if settings.seen[8] != state.revisions[8] {
        if let Some(target) = state.collection.target {
            settings.collection = target;
        }
        settings.seen[8] = state.revisions[8];
    }
    for (r, mut text) in &mut texts {
        let next = vessel(r.0).map_or_else(
            || "No vessel loaded".to_string(),
            |c| {
                format!(
                    "{} / {}\n{:.1}K | pH {:.1}",
                    c.solution.total_volume(),
                    c.kind.capacity(),
                    c.solution.temperature.0,
                    c.solution.ph(),
                )
            },
        );
        set_text(&mut text, next);
    }

    let held = hands.iter().next().and_then(|(actor, active)| {
        inventory.iter().find(|(s, _)| {
            s.owner == actor && s.slot == crate::containers::CarrySlot::Hand(active.0)
        })
    });
    let book_key = crate::local_input::presentation::binding_label(
        "{book}",
        bindings
            .as_deref()
            .map_or(KeyCode::KeyB, |s| s.bindings.book),
        instructions.as_deref(),
    );
    for children in &book_buttons {
        for child in children {
            if let Ok(mut text) = captions.get_mut(*child) {
                set_text(&mut text, format!("Full book  ·  {book_key}"));
            }
        }
    }

    for (n, children) in &numbers {
        let value = match n.0 {
            0 | 1 => format!("Rate {:.2}u/s", settings.rate[n.0 as usize]),
            2 | 3 => settings.target[n.0 as usize - 2]
                .map_or("No cutoff".to_string(), |t| format!("Cutoff {t}")),
            4 => format!("Set {:.1}K", settings.temperature),
            _ => settings.collection.to_string(),
        };
        for child in children {
            if let Ok(mut t) = captions.get_mut(*child) {
                set_text(&mut t, &value);
            }
        }
    }

    let loading = carried.held_slot.map_or(held, |from| {
        hands.iter().next().and_then(|(actor, _)| {
            inventory
                .iter()
                .find(|(s, _)| s.owner == actor && s.slot == from)
        })
    });
    let loading_beaker = loading
        .and_then(|(_, c)| c)
        .is_some_and(|c| matches!(c.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker));
    for (action, mut tone, children) in &mut buttons {
        let (next_tone, caption) = match *action {
            Action::Load(socket) => (
                if loading_beaker
                    && (socket.fixed().is_none()
                        || loading
                            .and_then(|(_, c)| c)
                            .zip(vessel(socket))
                            .is_some_and(|(a, b)| {
                                !a.solution.is_empty()
                                    && b.solution.available_volume().is_positive()
                            }))
                {
                    if socket.fixed().is_none()
                        && vessel(socket).is_some()
                        && carried.held_slot.is_none()
                    {
                        ButtonTone::Utility
                    } else {
                        ButtonTone::Primary
                    }
                } else {
                    ButtonTone::Disabled
                },
                Some(load_caption(socket, vessel(socket).is_some()).to_string()),
            ),
            Action::Eject(socket) => (
                if vessel(socket).is_some() {
                    ButtonTone::Utility
                } else {
                    ButtonTone::Disabled
                },
                None,
            ),
            Action::Feed(i) => {
                let running = state.feeds[i as usize].running;
                let ready = vessel(BenchSocket::ALL[i as usize])
                    .zip(reaction)
                    .is_some_and(|(from, to)| {
                        !from.solution.is_empty() && to.solution.available_volume().is_positive()
                    });
                (
                    if running {
                        ButtonTone::ToggleOn
                    } else if ready {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Disabled
                    },
                    Some(feed_caption(running).to_string()),
                )
            }
            Action::Thermal => (
                if !thermal {
                    ButtonTone::Disabled
                } else if state.powered {
                    ButtonTone::ToggleOn
                } else {
                    ButtonTone::Primary
                },
                Some(
                    if !thermal {
                        "No heat module"
                    } else if state.powered {
                        if state.temperature < Kelvin::AMBIENT.0 {
                            "Cooling on"
                        } else {
                            "Heat on"
                        }
                    } else {
                        "Heat / cool off"
                    }
                    .to_string(),
                ),
            ),
            Action::Number(4) => (
                if thermal {
                    ButtonTone::Choice
                } else {
                    ButtonTone::Disabled
                },
                None,
            ),
            Action::Number(2 | 3) => (
                if let Action::Number(field) = action {
                    if pump(*field as usize - 2) {
                        ButtonTone::Choice
                    } else {
                        ButtonTone::Disabled
                    }
                } else {
                    ButtonTone::Disabled
                },
                None,
            ),
            Action::Buffer(_) => (
                if reaction.is_some_and(|r| !r.solution.is_empty()) {
                    ButtonTone::Choice
                } else {
                    ButtonTone::Disabled
                },
                None,
            ),
            Action::Collect => {
                let ready = reaction.zip(collection).is_some_and(|(from, to)| {
                    !from.solution.is_empty() && to.solution.available_volume().is_positive()
                });
                (
                    if state.collection.running {
                        ButtonTone::ToggleOn
                    } else if ready {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Disabled
                    },
                    Some(
                        if state.collection.running {
                            "Stop collection"
                        } else {
                            "Collect"
                        }
                        .to_string(),
                    ),
                )
            }
            Action::Dump => (
                if vessel(BenchSocket::Catalyst).is_some_and(|c| !c.solution.is_empty()) {
                    ButtonTone::Caution
                } else {
                    ButtonTone::Disabled
                },
                None,
            ),
            _ => continue,
        };
        if *tone != next_tone {
            *tone = next_tone;
        }
        if let Some(caption) = caption {
            for child in children {
                if let Ok(mut text) = captions.get_mut(*child) {
                    set_text(&mut text, &caption);
                }
            }
        }
    }
    for (status, mut text, mut color) in &mut statuses {
        let (next, ink) = match status.0 {
            BenchSocket::FeedA | BenchSocket::FeedB => {
                let i = status.0.index();
                let feed = &state.feeds[i];
                (
                    if feed.running || feed.delivered.is_positive() {
                        feed.target.map_or_else(
                            || format!("{} fed", feed.delivered),
                            |target| format!("{} / {target} fed", feed.delivered),
                        )
                    } else {
                        String::new()
                    },
                    if feed.running {
                        GOOD_TEXT
                    } else {
                        TEXT_SECONDARY
                    },
                )
            }
            BenchSocket::Reaction if state.flowing[..2].iter().all(|moved| moved.is_positive()) => {
                ("Agitating".to_string(), GOOD_TEXT)
            }
            BenchSocket::Reaction => liquids
                .iter()
                .find(|(s, _, _)| s.bench == bench && s.socket == BenchSocket::Reaction)
                .map_or((String::new(), TEXT_SECONDARY), |(_, c, activation)| {
                    reaction_status(&c.solution, activation, &db)
                }),
            BenchSocket::Catalyst => {
                match vessel(BenchSocket::Catalyst).filter(|c| !c.solution.is_empty()) {
                    None => ("No catalyst".to_string(), TEXT_DIM),
                    Some(bed) => (
                        format!(
                            "Catalyst: {}",
                            bed.solution
                                .iter()
                                .map(|(r, u)| format!(
                                    "{} {u} ({:.0}%)",
                                    db.reagents.get(r).name,
                                    bed.solution.purity_of(r) * 100.0
                                ))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        if state.flowing[..2].iter().any(|moved| moved.is_positive()) {
                            GOOD_TEXT
                        } else {
                            TEXT_SECONDARY
                        },
                    ),
                }
            }
            BenchSocket::Collection => (
                if state.collection.running {
                    format!(
                        "Collecting | {} / {}",
                        state.collection.delivered,
                        state.collection.target.unwrap_or(settings.collection)
                    )
                } else if state.collection.delivered.is_positive() {
                    format!("{} collected", state.collection.delivered)
                } else {
                    String::new()
                },
                if state.collection.running {
                    GOOD_TEXT
                } else {
                    TEXT_SECONDARY
                },
            ),
        };
        set_text(&mut text, next);
        if color.0 != ink {
            color.0 = ink;
        }
    }
}

fn set_text(text: &mut Text, next: impl Into<String>) {
    let next = crate::ui::font_safe_text(next.into());
    if text.0 != next {
        text.0 = next;
    }
}

fn reaction_status(
    solution: &chem_sim::Solution,
    activation: Option<&BenchAgitation>,
    db: &ChemDb,
) -> (String, Color) {
    if solution.is_empty() {
        return (String::new(), TEXT_SECONDARY);
    }
    let active = activation.map_or_else(
        || chem_sim::is_reacting(solution, &db.reactions),
        |a| chem_sim::is_reacting_with_activation(solution, &db.reactions, &a.0),
    );
    if active {
        return ("Reacting".to_string(), GOOD_TEXT);
    }
    let unfinished = db.reactions.physical_reactions().any(|r| {
        r.stage
            .as_ref()
            .is_some_and(|s| !s.fault && s.role != chem_sim::StageRole::Finish)
            && r.products
                .iter()
                .any(|(id, _)| solution.volume_of(*id).is_positive())
    });
    if unfinished || activation.is_some_and(|a| db.reactions.activation_pending(solution, &a.0)) {
        ("Unfinished | paused".to_string(), LABEL_INK)
    } else {
        ("Stable".to_string(), TEXT_SECONDARY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    #[test]
    fn live_composition_and_control_states_update_without_replacing_controls() {
        let mut app = App::new();
        app.insert_resource(data())
            .init_resource::<Settings>()
            .init_resource::<crate::ui::BookView>()
            .add_systems(Update, (draw, update_contents, readouts).chain());
        let mut bindings = crate::settings::Settings::default();
        bindings.bindings.book = KeyCode::KeyJ;
        app.insert_resource(bindings);
        let bench = app.world_mut().spawn(BenchState::default()).id();
        app.world_mut().spawn((
            LocalPlayer,
            InteractionMode::UsingMachine(bench),
            crate::containers::ActiveHand::default(),
        ));
        let mut reaction = Container::new(ContainerKind::LargeBeaker);
        for (key, amount) in [("saltwater", 20), ("water", 10)] {
            let id = app.world().resource::<ChemDb>().reagent(key);
            let _ = reaction
                .solution
                .add_profiled(id, Units::whole(amount), 0.8, 7.0);
        }
        let reaction = app
            .world_mut()
            .spawn((
                reaction,
                InBench {
                    bench,
                    socket: BenchSocket::Reaction,
                },
            ))
            .id();
        let mut feed = Container::new(ContainerKind::LargeBeaker);
        let sugar = app.world().resource::<ChemDb>().reagent("sugar");
        let _ = feed.solution.add(sugar, Units::whole(10));
        app.world_mut().spawn((
            feed,
            InBench {
                bench,
                socket: BenchSocket::FeedA,
            },
        ));
        app.world_mut().spawn((
            Container::new(ContainerKind::LargeBeaker),
            InBench {
                bench,
                socket: BenchSocket::Collection,
            },
        ));
        app.update();
        let rendered = |app: &mut App| {
            let world = app.world_mut();
            world
                .query::<&Text>()
                .iter(world)
                .map(|t| t.0.clone())
                .collect::<Vec<_>>()
        };
        let text = rendered(&mut app);
        for expected in [
            "Saltwater",
            "Water",
            "Sugar",
            "20u",
            "10u",
            "80%",
            "Empty",
            "No vessel loaded",
        ] {
            assert!(
                text.iter().any(|t| t == expected),
                "missing measured content {expected}: {text:?}"
            );
        }
        assert!(text
            .iter()
            .any(|t| t.contains("Full book") && t.contains('J')));
        assert!(text.iter().any(|t| t == "Eject"));
        assert!(!text.iter().any(|t| t == "Agitate" || t == "Agitating"));
        assert!(text.iter().any(|t| t == "Acidic buffer -1 pH"));
        assert!(!text
            .iter()
            .any(|t| t.contains("selected") || t.contains("Take out") || t.contains("Swap hand")));
        let valve = {
            let world = app.world_mut();
            world
                .query::<(Entity, &Action)>()
                .iter(world)
                .find(|(_, a)| matches!(a, Action::Feed(0)))
                .unwrap()
                .0
        };
        assert_eq!(
            app.world().get::<ButtonTone>(valve),
            Some(&ButtonTone::Primary)
        );

        let saline = app.world().resource::<ChemDb>().reagent("saline_glucose");
        let saline_name = app
            .world()
            .resource::<ChemDb>()
            .reagents
            .get(saline)
            .name
            .clone();
        {
            let mut container = app.world_mut().get_mut::<Container>(reaction).unwrap();
            container.solution.clear();
            let _ = container
                .solution
                .add_profiled(saline, Units::whole(40), 0.8, 7.0);
        }
        app.world_mut().get_mut::<BenchState>(bench).unwrap().feeds[0].running = true;
        app.update();
        let text = rendered(&mut app);
        assert!(text.iter().any(|t| t == &saline_name));
        assert!(!text.iter().any(|t| t == "Saltwater" || t == "Water"));
        assert!(text.iter().any(|t| t == "Stop feed"));
        assert!(
            !text.iter().any(|t| t == "Agitating"),
            "open valves are not actual flow"
        );
        app.world_mut()
            .get_mut::<BenchState>(bench)
            .unwrap()
            .flowing = [Units::from_f64(0.2), Units::from_f64(0.2), Units::ZERO];
        app.update();
        assert!(rendered(&mut app).iter().any(|t| t == "Agitating"));
        assert_eq!(
            app.world().get::<ButtonTone>(valve),
            Some(&ButtonTone::ToggleOn),
            "live readouts replaced the valve"
        );
        assert!(
            !app.world()
                .contains_resource::<crate::knowledge::Knowledge>(),
            "instrument display must not require discovery changes"
        );

        app.world_mut().entity_mut(reaction).remove::<InBench>();
        app.update();
        assert!(!rendered(&mut app).iter().any(|t| t == &saline_name));
    }

    #[test]
    fn process_status_distinguishes_stalled_material_from_finished_and_failed_mixtures() {
        let db = data();
        let mut solution = chem_sim::Solution::new(Units::whole(100));
        let _ = solution.add(db.reagent("synthflesh_unfinished"), Units::whole(20));
        assert_eq!(
            reaction_status(&solution, None, &db).0,
            "Unfinished | paused"
        );
        solution.temperature = Kelvin(330.0);
        assert_eq!(reaction_status(&solution, None, &db).0, "Reacting");
        for key in ["synthflesh", "spent_medium"] {
            solution.clear();
            let _ = solution.add(db.reagent(key), Units::whole(20));
            assert_eq!(reaction_status(&solution, None, &db).0, "Stable");
        }
    }

    #[test]
    fn leaving_the_bench_closes_the_local_view_before_the_server_roundtrip() {
        let mut app = App::new();
        app.init_resource::<Settings>()
            .init_resource::<crate::ui::BookView>()
            .init_resource::<BenchNumberDraft>()
            .add_message::<BenchCommand>()
            .add_message::<crate::interaction::LeaveMachineRequested>()
            .add_systems(Update, clicks);
        let bench = app.world_mut().spawn(BenchState::default()).id();
        let actor = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::UsingMachine(bench)))
            .id();
        app.world_mut().spawn((Interaction::Pressed, Action::Close));
        app.update();
        assert_eq!(
            *app.world().get::<InteractionMode>(actor).unwrap(),
            InteractionMode::Roaming
        );
        let mut cursor = MessageCursor::<crate::interaction::LeaveMachineRequested>::default();
        assert_eq!(
            cursor
                .read(
                    app.world()
                        .resource::<Messages<crate::interaction::LeaveMachineRequested>>()
                )
                .count(),
            1
        );
    }

    #[test]
    fn loading_uses_the_inventory_selection_and_keeps_the_bench_open() {
        let mut app = App::new();
        app.init_resource::<Settings>()
            .init_resource::<crate::ui::BookView>()
            .init_resource::<BenchNumberDraft>()
            .add_message::<BenchCommand>()
            .add_message::<crate::interaction::LeaveMachineRequested>()
            .add_systems(Update, clicks);
        let bench = app.world_mut().spawn(BenchState::default()).id();
        let actor = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::UsingMachine(bench)))
            .id();
        app.world_mut()
            .resource_mut::<crate::ui::BookView>()
            .held_slot = Some(crate::containers::CarrySlot::Pack(2));
        app.world_mut()
            .spawn((Interaction::Pressed, Action::Load(BenchSocket::Reaction)));
        app.update();
        let mut cursor = MessageCursor::<BenchCommand>::default();
        let commands: Vec<_> = cursor
            .read(app.world().resource::<Messages<BenchCommand>>())
            .collect();
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands[0].action,
            BenchAction::Load {
                socket: BenchSocket::Reaction,
                from: Some(crate::containers::CarrySlot::Pack(2)),
            }
        ));
        assert_eq!(
            *app.world().get::<InteractionMode>(actor).unwrap(),
            InteractionMode::UsingMachine(bench)
        );
        assert_eq!(
            app.world().resource::<crate::ui::BookView>().held_slot,
            None
        );
    }
}
