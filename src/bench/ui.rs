//! Screen-space instruments surround the live apparatus; inventory stays docked.
use super::*;
use crate::local_input::text_entry::{Outcome, Target, TextEntry};
use crate::player::LocalPlayer;
use crate::ui::{
    instrument_preview, label, ButtonTone, InstrumentGlass, GOOD_TEXT, INSET_BG, LABEL_INK,
    PANEL_BG, TEXT, TEXT_DIM, TEXT_SECONDARY,
};

const CATALYST_ACCENT: Color = Color::srgb(0.89, 0.72, 0.43);
const CATALYST_X_PADDING: f32 = 6.0;
const CATALYST_BORDER: f32 = 1.0;
const CATALYST_ACCENT_BORDER: f32 = 3.0;

pub(super) struct BenchUiPlugin;
impl Plugin for BenchUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BenchNumberDraft>()
            .init_resource::<FeedPour>()
            .init_resource::<Settings>()
            .init_resource::<crate::ui::BookView>()
            .add_plugins(crate::ui::BenchInventoryPlugin)
            .add_systems(
                Update,
                (
                    draw,
                    update_contents,
                    clicks,
                    edit_numbers,
                    draw_feed_pour,
                    show_reactor_controls,
                    readouts,
                )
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
#[derive(Resource, Default)]
pub(crate) struct FeedPour {
    target: Option<(Entity, BenchSocket, Entity)>,
    reagent: Option<ReagentId>,
    amount: Option<Units>,
}

impl FeedPour {
    pub(crate) fn close(&mut self, mode: InteractionMode) -> bool {
        if self
            .target
            .is_some_and(|(bench, _, _)| mode == InteractionMode::UsingMachine(bench))
        {
            *self = default();
            return true;
        }
        false
    }

    fn selection(&self, source: &chem_sim::Solution, space: Units) -> Option<(ReagentId, Units)> {
        let reagent = self
            .reagent
            .filter(|reagent| source.volume_of(*reagent).is_positive())
            .or_else(|| source.iter().next().map(|(reagent, _)| reagent))?;
        let limit = source.volume_of(reagent).min(space);
        Some((reagent, self.amount.unwrap_or(limit).min(limit)))
    }
}

#[derive(Component)]
struct FeedPourPanel;
#[derive(Component)]
struct FeedSource;

#[derive(PartialEq, Eq)]
struct FeedPourReading {
    socket: BenchSocket,
    source: Entity,
    kind: ContainerKind,
    volume: Units,
    reagents: Vec<(ReagentId, Units)>,
    selected: ReagentId,
    amount: Units,
}

fn selected_vessel<'a>(
    carried: &crate::ui::BookView,
    hands: &Query<(Entity, Option<&crate::containers::ActiveHand>), With<LocalPlayer>>,
    inventory: &'a Query<(Entity, &InventorySlot, &Container)>,
) -> Option<(Entity, &'a Container)> {
    let (owner, active) = hands.iter().next()?;
    let slot = carried.held_slot.unwrap_or_else(|| {
        crate::containers::CarrySlot::Hand(active.copied().unwrap_or_default().0)
    });
    inventory.iter().find_map(|(entity, location, container)| {
        (location.owner == owner
            && location.slot == slot
            && container.kind.capacity().is_positive())
        .then_some((entity, container))
    })
}
#[derive(Resource)]
struct Settings {
    rate: [f32; 2],
    target: [Option<Units>; 2],
    temperature: f32,
    collection: Units,
    nonce: u64,
    seen: [u64; 11],
    show_conditions: bool,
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
            show_conditions: false,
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
struct ReactorControls(bool);
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ReactorVessels {
    reactor: Option<Entity>,
    catalyst: Option<Entity>,
}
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
    ChoosePour(BenchSocket),
    ChooseReagent(ReagentId),
    ConfirmPour,
    ClosePour,
    ReturnFeed(BenchSocket),
    Eject(BenchSocket),
    Feed(u8),
    Thermal,
    Conditions,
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
    if socket == BenchSocket::Reaction {
        "Pour batch"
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

#[allow(clippy::too_many_arguments)]
fn draw(
    mut commands: Commands,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    benches: Query<&BenchState>,
    vessels: Query<(Entity, &InBench)>,
    roots: Query<Entity, With<Root>>,
    mut previous: Local<Option<(Entity, [bool; 4], bool, ReactorVessels)>>,
    mut settings: ResMut<Settings>,
    book: Option<Res<crate::ui::BookView>>,
) {
    let bench = modes.iter().next().and_then(|m| {
        if let InteractionMode::UsingMachine(e) = m {
            benches.contains(*e).then_some(*e)
        } else {
            None
        }
    });
    let guided = book
        .as_deref()
        .is_some_and(crate::ui::BookView::guide_active);
    let mut previews = ReactorVessels::default();
    if let Some(bench) = bench {
        for (entity, relation) in vessels
            .iter()
            .filter(|(_, relation)| relation.bench == bench)
        {
            match relation.socket {
                BenchSocket::Reaction => previews.reactor = Some(entity),
                BenchSocket::Catalyst => previews.catalyst = Some(entity),
                _ => {}
            }
        }
    }
    let key = bench.and_then(|e| {
        benches
            .get(e)
            .ok()
            .map(|s| (e, s.modules, guided, previews))
    });
    if *previous == key {
        return;
    }
    if previous.map(|(bench, ..)| bench) != bench {
        settings.show_conditions = false;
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
                    header.spawn(label("SYNTHESIS BENCH", 17.0, accent));
                    header.spawn(styled_button(
                        "Bench Reference",
                        crate::ui::PanelAction::OpenNotebook,
                        ButtonTone::Utility,
                    ));
                    if guided {
                        header.spawn(styled_button(
                            "Guide",
                            crate::ui::PanelAction::OpenNotebookGuide,
                            ButtonTone::Utility,
                        ));
                    }
                    header.spawn((
                        styled_button("Field Manual", Action::Book, ButtonTone::Utility),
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
                dock_card(root, socket, state, accent, previews);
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
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    ..default()
                },
                BackgroundColor(PANEL_BG),
                BorderColor::all(accent.with_alpha(0.65)),
            ))
            .with_children(|dock| {
                dock.spawn((FeedSource, label("", 14.0, TEXT_SECONDARY)));
                dock.spawn(crate::ui::bench_inventory_footer());
            });
        });
}

fn control_row() -> Node {
    Node {
        flex_wrap: FlexWrap::Wrap,
        flex_shrink: 0.0,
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
    previews: ReactorVessels,
) {
    parent
        .spawn((
            StationCard(socket),
            crate::ui::projected::AvoidProjected,
            crate::ui::ScrollPane,
            ScrollPosition::default(),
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
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(INSET_BG),
            BorderColor::all(accent.with_alpha(0.6)),
        ))
        .with_children(|card| {
            if socket == BenchSocket::Reaction {
                catalyst_bed(card, previews.catalyst);
                // Match the Catalyst bed's inner edges so their glass slots share a centerline.
                card.spawn(Node {
                    margin: UiRect {
                        left: px(CATALYST_X_PADDING + CATALYST_ACCENT_BORDER),
                        right: px(CATALYST_X_PADDING + CATALYST_BORDER),
                        ..default()
                    },
                    ..instrument_row()
                })
                .with_children(|reactor| {
                    reactor.spawn(instrument_labels()).with_children(|labels| {
                        labels.spawn(label("REACTOR", 16.0, accent));
                        labels.spawn((Readout(socket), label("", 14.0, TEXT_SECONDARY)));
                    });
                    instrument_preview(reactor, previews.reactor, InstrumentGlass::Beaker);
                });
            } else {
                card.spawn(label(socket.label().to_uppercase(), 16.0, accent));
                card.spawn((
                    Readout(socket),
                    label("", 14.0, TEXT_SECONDARY),
                    Node {
                        min_height: px(36),
                        ..default()
                    },
                ));
            }
            card.spawn(control_row()).with_children(|actions| {
                if socket.is_feed() {
                    actions.spawn(styled_button(
                        "Add reagent",
                        Action::ChoosePour(socket),
                        ButtonTone::Disabled,
                    ));
                    actions.spawn(styled_button(
                        "Return",
                        Action::ReturnFeed(socket),
                        ButtonTone::Disabled,
                    ));
                    return;
                }
                actions.spawn(styled_button(
                    load_caption(socket, false),
                    Action::Load(socket),
                    ButtonTone::Disabled,
                ));
                if socket == BenchSocket::Reaction {
                    actions.spawn(styled_button(
                        "Conditions",
                        Action::Conditions,
                        ButtonTone::Utility,
                    ));
                }
                if socket == BenchSocket::Collection {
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
                    card.spawn((
                        ReactorControls(true),
                        Node {
                            display: Display::None,
                            flex_direction: FlexDirection::Column,
                            flex_shrink: 0.0,
                            row_gap: px(3),
                            ..default()
                        },
                    ))
                    .with_children(|parameters| {
                        parameters.spawn(control_row()).with_children(|controls| {
                            number(controls, 4, "Target", thermal);
                            controls.spawn(styled_button(
                                "Heat off",
                                Action::Thermal,
                                ButtonTone::Disabled,
                            ));
                        });
                        parameters.spawn(control_row()).with_children(|controls| {
                            controls.spawn(styled_button(
                                "Acidic -1 pH",
                                Action::Buffer(true),
                                ButtonTone::Choice,
                            ));
                            controls.spawn(styled_button(
                                "Basic +1 pH",
                                Action::Buffer(false),
                                ButtonTone::Choice,
                            ));
                        });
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
            card.spawn((
                Status(socket),
                label("", 13.0, TEXT_SECONDARY),
                Node {
                    min_height: px(18),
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
        });
}

fn instrument_row() -> Node {
    Node {
        align_items: AlignItems::Center,
        column_gap: px(9),
        flex_shrink: 0.0,
        ..default()
    }
}

fn instrument_labels() -> Node {
    Node {
        width: percent(55),
        min_width: px(0),
        flex_direction: FlexDirection::Column,
        row_gap: px(2),
        ..default()
    }
}

fn catalyst_bed(card: &mut ChildSpawnerCommands, vessel: Option<Entity>) {
    card.spawn((
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            row_gap: px(3),
            padding: UiRect::axes(px(CATALYST_X_PADDING), px(4)),
            border: UiRect {
                left: px(CATALYST_ACCENT_BORDER),
                ..UiRect::all(px(CATALYST_BORDER))
            },
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(Color::srgb(0.16, 0.125, 0.09)),
        BorderColor::all(CATALYST_ACCENT.with_alpha(0.68)),
    ))
    .with_children(|bed| {
        bed.spawn(instrument_row()).with_children(|instrument| {
            instrument
                .spawn(instrument_labels())
                .with_children(|labels| {
                    labels.spawn(label("CATALYST BED", 14.0, CATALYST_ACCENT));
                    labels.spawn((Status(BenchSocket::Catalyst), label("", 13.0, TEXT)));
                });
            instrument_preview(instrument, vessel, InstrumentGlass::Cylinder);
        });
        bed.spawn((ReactorControls(false), control_row()))
            .with_children(|controls| {
                controls.spawn(styled_button(
                    "Add catalyst",
                    Action::ChoosePour(BenchSocket::Catalyst),
                    ButtonTone::Disabled,
                ));
                controls.spawn(styled_button(
                    "Clear bed",
                    Action::Dump,
                    ButtonTone::Disabled,
                ));
            });
    });
}

fn show_reactor_controls(
    settings: Res<Settings>,
    mut panels: Query<(&mut Node, &ReactorControls)>,
) {
    for (mut node, view) in &mut panels {
        let display = if settings.show_conditions == view.0 {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
    }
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
    mut pour: ResMut<FeedPour>,
    mut carried: ResMut<crate::ui::BookView>,
    hands: Query<(Entity, Option<&crate::containers::ActiveHand>), With<LocalPlayer>>,
    inventory: Query<(Entity, &InventorySlot, &Container)>,
    liquids: Query<(&InBench, &Container)>,
    mut send: MessageWriter<BenchCommand>,
    mut leave: MessageWriter<crate::interaction::LeaveMachineRequested>,
) {
    let Some(bench) = local_modes.iter().next().and_then(|m| m.claimed_machine()) else {
        return;
    };
    let Ok(state) = benches.get(bench) else {
        return;
    };
    let feed_space = |socket| {
        liquids
            .iter()
            .find_map(|(relation, container)| {
                (relation.bench == bench && relation.socket == socket)
                    .then(|| container.solution.available_volume())
            })
            .unwrap_or(Units::ZERO)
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
            Action::Conditions => {
                settings.show_conditions = !settings.show_conditions;
                continue;
            }
            Action::Number(field) => {
                let pour_amount = || {
                    let (_, socket, _) = pour.target?;
                    let (_, source) = selected_vessel(&carried, &hands, &inventory)?;
                    pour.selection(&source.solution, feed_space(socket))
                        .map(|(_, amount)| amount)
                };
                draft.bench = Some(bench);
                draft.field = field;
                draft.editing = true;
                draft.text = match field {
                    0 | 1 => settings.rate[field as usize].to_string(),
                    2 | 3 => settings.target[field as usize - 2]
                        .map_or("0".to_string(), |t| t.as_f32().to_string()),
                    4 => settings.temperature.to_string(),
                    5 => settings.collection.as_f32().to_string(),
                    _ => pour_amount().unwrap_or(Units::ZERO).as_f32().to_string(),
                };
                continue;
            }
            Action::Load(socket) => BenchAction::Load {
                socket,
                from: carried.held_slot.take(),
            },
            Action::ChoosePour(socket) => {
                let Some((source, _)) = selected_vessel(&carried, &hands, &inventory) else {
                    continue;
                };
                *pour = FeedPour {
                    target: Some((bench, socket, source)),
                    ..default()
                };
                continue;
            }
            Action::ChooseReagent(reagent) => {
                pour.reagent = Some(reagent);
                pour.amount = None;
                continue;
            }
            Action::ClosePour => {
                *pour = default();
                draft.editing = false;
                continue;
            }
            Action::ConfirmPour => {
                let Some((_, socket, expected)) =
                    pour.target.filter(|(target, _, _)| *target == bench)
                else {
                    continue;
                };
                let Some((source, contents)) = selected_vessel(&carried, &hands, &inventory) else {
                    continue;
                };
                if source != expected {
                    continue;
                }
                let Some((reagent, amount)) =
                    pour.selection(&contents.solution, feed_space(socket))
                else {
                    continue;
                };
                *pour = default();
                BenchAction::PourReagent {
                    socket,
                    source,
                    reagent,
                    amount,
                }
            }
            Action::ReturnFeed(socket) => {
                let Some((destination, _)) = selected_vessel(&carried, &hands, &inventory) else {
                    continue;
                };
                BenchAction::ReturnFeed {
                    socket,
                    destination,
                }
            }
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
    mut pour: ResMut<FeedPour>,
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
                        5 => settings.collection = Units::from_f64(n.clamp(0.01, 100.0) as f64),
                        _ => pour.amount = Some(Units::from_f64(n.clamp(0.01, 100.0) as f64)),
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
                        5 => state
                            .collection
                            .running
                            .then_some(BenchAction::Collect(settings.collection)),
                        _ => None,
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

fn draw_feed_pour(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut pour: ResMut<FeedPour>,
    carried: Res<crate::ui::BookView>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    hands: Query<(Entity, Option<&crate::containers::ActiveHand>), With<LocalPlayer>>,
    inventory: Query<(Entity, &InventorySlot, &Container)>,
    liquids: Query<(&InBench, &Container)>,
    panels: Query<Entity, With<FeedPourPanel>>,
    mut sources: Query<&mut Text, With<FeedSource>>,
    mut previous: Local<Option<FeedPourReading>>,
) {
    let source = selected_vessel(&carried, &hands, &inventory);
    for mut text in &mut sources {
        let description = source.map_or_else(
            || "Hold or select a source container.".to_owned(),
            |(_, container)| {
                format!(
                    "Source  |  {}  {}",
                    container.kind.label(),
                    container.solution.total_volume()
                )
            },
        );
        set_text(&mut text, description);
    }
    let next = pour.target.and_then(|(bench, socket, expected)| {
        if !modes
            .iter()
            .any(|mode| *mode == InteractionMode::UsingMachine(bench))
            || carried.reference_open(InteractionMode::UsingMachine(bench))
        {
            return None;
        }
        let (entity, source) = source?;
        if entity != expected {
            return None;
        }
        let (_, feed) = liquids
            .iter()
            .find(|(relation, _)| relation.bench == bench && relation.socket == socket)?;
        let (selected, amount) =
            pour.selection(&source.solution, feed.solution.available_volume())?;
        Some(FeedPourReading {
            socket,
            source: entity,
            kind: source.kind,
            volume: source.solution.total_volume(),
            reagents: source.solution.iter().collect(),
            selected,
            amount,
        })
    });
    if next.is_none() && pour.target.is_some() {
        *pour = default();
    }
    if *previous == next {
        return;
    }
    for entity in &panels {
        commands.entity(entity).despawn();
    }
    *previous = next;
    let Some(reading) = previous.as_ref() else {
        return;
    };
    let accent = if reading.socket == BenchSocket::Catalyst {
        CATALYST_ACCENT
    } else {
        crate::ui::section_title_color(MachineKind::SynthesisBench)
    };
    commands
        .spawn((
            FeedPourPanel,
            crate::menu::NavigationScope(32),
            GlobalZIndex(48),
            Node {
                position_type: PositionType::Absolute,
                top: px(0),
                left: px(0),
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(16)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.02, 0.03, 0.05, 0.66)),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|overlay| {
            overlay
                .spawn((
                    Node {
                        width: percent(100),
                        max_width: px(510),
                        max_height: percent(100),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(14)),
                        row_gap: px(9),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    BackgroundColor(PANEL_BG),
                    BorderColor::all(accent.with_alpha(0.65)),
                ))
                .with_children(|panel| {
                    panel.spawn(label(
                        format!("Add to {}", reading.socket.label()),
                        22.0,
                        TEXT,
                    ));
                    panel
                        .spawn(Node {
                            align_items: AlignItems::Start,
                            column_gap: px(12),
                            ..default()
                        })
                        .with_children(|body| {
                            body.spawn((
                                Node {
                                    width: px(112),
                                    flex_shrink: 0.0,
                                    flex_direction: FlexDirection::Column,
                                    align_items: AlignItems::Center,
                                    row_gap: px(5),
                                    padding: UiRect::all(px(8)),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(5)),
                                    ..default()
                                },
                                BackgroundColor(INSET_BG),
                                BorderColor::all(accent.with_alpha(0.35)),
                            ))
                            .with_children(|source| {
                                source.spawn(label("FROM", 12.0, TEXT_SECONDARY));
                                crate::ui::beaker_preview_sized(
                                    source,
                                    Some(reading.source),
                                    48.0,
                                    55.0,
                                );
                                source.spawn(label(reading.kind.label(), 13.0, TEXT));
                                source.spawn(label(
                                    format!("{} / {}", reading.volume, reading.kind.capacity()),
                                    13.0,
                                    TEXT_SECONDARY,
                                ));
                            });
                            body.spawn((
                                crate::ui::ScrollPane,
                                ScrollPosition::default(),
                                Node {
                                    min_width: px(0),
                                    max_height: px(190),
                                    flex_grow: 1.0,
                                    flex_direction: FlexDirection::Column,
                                    overflow: Overflow::scroll_y(),
                                    row_gap: px(4),
                                    ..default()
                                },
                            ))
                            .with_children(|options| {
                                for &(id, available) in &reading.reagents {
                                    let reagent = db.reagents.get(id);
                                    let [r, g, b] = reagent.color;
                                    reagent_option(
                                        options,
                                        id,
                                        &reagent.name,
                                        Color::srgb(r, g, b),
                                        available,
                                        id == reading.selected,
                                        accent,
                                    );
                                }
                            });
                        });
                    panel.spawn(control_row()).with_children(|buttons| {
                        buttons.spawn(styled_button(
                            format!("Amount {}", reading.amount),
                            Action::Number(6),
                            ButtonTone::Choice,
                        ));
                        buttons.spawn(styled_button(
                            format!("Pour {}", reading.amount),
                            Action::ConfirmPour,
                            if reading.amount.is_positive() {
                                ButtonTone::Primary
                            } else {
                                ButtonTone::Disabled
                            },
                        ));
                        buttons.spawn(styled_button(
                            "Cancel",
                            Action::ClosePour,
                            ButtonTone::Utility,
                        ));
                    });
                });
        });
}

fn reagent_option(
    options: &mut ChildSpawnerCommands,
    id: ReagentId,
    name: &str,
    color: Color,
    amount: Units,
    selected: bool,
    accent: Color,
) {
    let mut option = options.spawn((
        Button,
        Action::ChooseReagent(id),
        ButtonTone::Utility,
        Node {
            width: percent(100),
            min_height: px(34),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            column_gap: px(7),
            padding: UiRect::axes(px(8), px(4)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(accent.with_alpha(0.35)),
    ));
    if selected {
        option.insert(crate::ui::Selected);
    }
    option.with_children(|row| {
        row.spawn(crate::ui::swatch_chip(color));
        row.spawn((
            label(name, 16.0, TEXT),
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                ..default()
            },
        ));
        if selected {
            row.spawn(label("Selected", 12.0, TEXT_SECONDARY));
        }
        row.spawn((
            label(amount.to_string(), 14.0, accent),
            BackgroundColor(INSET_BG),
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(6), px(2)),
                border_radius: BorderRadius::all(px(4)),
                ..default()
            },
        ));
    });
}

#[cfg(test)]
pub(super) fn preview_feed_pour(world: &mut World) {
    use bevy::ecs::system::RunSystemOnce;
    let button = world
        .query::<(Entity, &Action, &ButtonTone)>()
        .iter(world)
        .find_map(|(entity, action, tone)| {
            (matches!(action, Action::ChoosePour(BenchSocket::FeedA))
                && *tone == ButtonTone::Primary)
                .then_some(entity)
        })
        .expect("a selected source can pour into Feed A");
    *world.get_mut::<Interaction>(button).unwrap() = Interaction::Pressed;
    world.run_system_once(clicks).unwrap();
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
    hands: Query<(Entity, Option<&crate::containers::ActiveHand>), With<LocalPlayer>>,
    inventory: Query<(Entity, &InventorySlot, &Container)>,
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
                set_text(&mut text, format!("Field Manual  ·  {book_key}"));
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

    let loading = selected_vessel(&carried, &hands, &inventory).map(|(_, container)| container);
    for (action, mut tone, children) in &mut buttons {
        let (next_tone, caption) = match *action {
            Action::Load(socket) => (
                if loading.is_some()
                    && (socket.fixed().is_none()
                        || loading.zip(vessel(socket)).is_some_and(|(a, b)| {
                            !a.solution.is_empty() && b.solution.available_volume().is_positive()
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
            Action::ChoosePour(socket) | Action::ReturnFeed(socket) => {
                let live = socket.is_feed() && state.feeds[socket.index()].running;
                let returning = matches!(action, Action::ReturnFeed(_));
                let ready = loading.zip(vessel(socket)).is_some_and(|(source, feed)| {
                    let (from, to) = if returning {
                        (feed, source)
                    } else {
                        (source, feed)
                    };
                    !from.solution.is_empty() && to.solution.available_volume().is_positive()
                });
                (
                    if !live && ready {
                        if returning {
                            ButtonTone::Utility
                        } else {
                            ButtonTone::Primary
                        }
                    } else {
                        ButtonTone::Disabled
                    },
                    None,
                )
            }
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
            Action::Conditions => (
                if settings.show_conditions {
                    ButtonTone::ToggleOn
                } else {
                    ButtonTone::Utility
                },
                None,
            ),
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
                    None => ("Empty".to_string(), TEXT_DIM),
                    Some(bed) => (
                        bed.solution
                            .iter()
                            .map(|(r, u)| {
                                format!(
                                    "{} {u} ({:.0}%)",
                                    db.reagents.get(r).name,
                                    bed.solution.purity_of(r) * 100.0
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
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
        assert!(
            text.iter()
                .any(|t| t.contains("Field Manual") && t.contains('J'))
        );
        assert!(text.iter().any(|t| t == "Eject"));
        assert!(!text.iter().any(|t| t == "Agitate" || t == "Agitating"));
        assert!(text.iter().any(|t| t == "Acidic -1 pH"));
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
            .init_resource::<FeedPour>()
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
            .init_resource::<FeedPour>()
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
