//! Radio dispatch: banner, feed cards and the radio log.

use super::*;

#[derive(Clone)]
pub(super) struct DispatchItem {
    pub(super) entry: RadioEntry,
    pub(super) remaining: f32,
}

impl DispatchItem {
    pub(super) fn new(entry: RadioEntry) -> Self {
        Self {
            remaining: dispatch_seconds(&entry),
            entry,
        }
    }

    /// Fades in over 0.2s and out over the last 0.5s.
    pub(super) fn alpha(&self) -> f32 {
        let elapsed = dispatch_seconds(&self.entry) - self.remaining;
        (elapsed / 0.2).clamp(0.0, 1.0) * (self.remaining / 0.5).clamp(0.0, 1.0)
    }
}

/// What the radio HUD is showing, and what is waiting for room.
///
/// Urgent-and-above lines take the one top banner, a higher priority preempting
/// a lower one. Everything else shares a short stack bottom-left, so a burst
/// drains several at a time instead of single file. Silent lines are the
/// chemist's own action feedback rather than radio traffic: they skip both and
/// show at once under the crosshair. A line that would wait too long is counted
/// as missed instead of vanishing - it is still in the Standing Board's
/// history, and the feed's chip says so.
#[derive(Resource, Default)]
pub(super) struct RadioDispatchQueue {
    pub(super) baselined: bool,
    pub(super) cursor: Option<u64>,
    pub(super) pending: VecDeque<DispatchItem>,
    pub(super) banner: Option<DispatchItem>,
    pub(super) feed: Vec<DispatchItem>,
    pub(super) note: Option<DispatchItem>,
    pub(super) missed: u32,
}

impl RadioDispatchQueue {
    pub(super) fn ingest(&mut self, log: &RadioLog) {
        if !self.baselined {
            self.baselined = true;
            self.cursor = log.entries.back().map(|entry| entry.sequence);
            return;
        }
        self.cursor = self.cursor.max(log.history_through());
        let cursor = self.cursor;
        let arrivals: Vec<RadioEntry> = log
            .entries
            .iter()
            .filter(|entry| cursor.is_none_or(|cursor| entry.sequence > cursor))
            .cloned()
            .collect();
        for entry in arrivals {
            self.cursor = Some(entry.sequence);
            self.enqueue(entry);
        }
    }

    pub(super) fn enqueue(&mut self, entry: RadioEntry) {
        let incoming = DispatchItem::new(entry);
        if incoming.entry.silent {
            // Newest wins: it describes what the chemist just did.
            self.note = Some(incoming);
            return;
        }
        let preempts = incoming.entry.priority >= RadioPriority::Urgent
            && self
                .banner
                .as_ref()
                .is_some_and(|banner| incoming.entry.priority > banner.entry.priority);
        if preempts {
            if let Some(interrupted) = self.banner.take() {
                self.pending.push_front(interrupted);
            }
            self.banner = Some(incoming);
        } else {
            self.pending.push_back(incoming);
        }
        self.trim_pending();
    }

    /// Only feed traffic is ever trimmed; an urgent line always gets its banner.
    pub(super) fn trim_pending(&mut self) {
        let feed_waiting = |pending: &VecDeque<DispatchItem>| {
            pending
                .iter()
                .filter(|item| item.entry.priority < RadioPriority::Urgent)
                .count()
        };
        while feed_waiting(&self.pending) > RADIO_PENDING_CAPACITY {
            let Some(discard) = self
                .pending
                .iter()
                .position(|item| item.entry.priority == RadioPriority::Ambient)
                .or_else(|| {
                    self.pending
                        .iter()
                        .position(|item| item.entry.priority == RadioPriority::Routine)
                })
            else {
                break;
            };
            self.pending.remove(discard);
            self.missed += 1;
        }
    }

    pub(super) fn tick(&mut self, delta: f32) {
        for slot in [&mut self.banner, &mut self.note] {
            if slot.as_mut().is_some_and(|item| {
                item.remaining -= delta;
                item.remaining <= 0.0
            }) {
                *slot = None;
            }
        }
        self.feed.retain_mut(|item| {
            item.remaining -= delta;
            item.remaining > 0.0
        });
    }

    pub(super) fn start_next(&mut self) {
        if self.banner.is_none() {
            let highest = self
                .pending
                .iter()
                .map(|item| item.entry.priority)
                .filter(|priority| *priority >= RadioPriority::Urgent)
                .max();
            if let Some(highest) = highest {
                let index = self
                    .pending
                    .iter()
                    .position(|item| item.entry.priority == highest)
                    .unwrap_or(0);
                self.banner = self.pending.remove(index);
            }
        }
        while self.feed.len() < RADIO_FEED_SLOTS {
            let Some(index) = self
                .pending
                .iter()
                .position(|item| item.entry.priority < RadioPriority::Urgent)
            else {
                break;
            };
            self.feed.extend(self.pending.remove(index));
        }
    }

    pub(super) fn shown(&self) -> impl Iterator<Item = &DispatchItem> {
        self.banner.iter().chain(&self.feed).chain(&self.note)
    }
}

pub(super) fn dispatch_seconds(entry: &RadioEntry) -> f32 {
    if entry.silent {
        return 3.5;
    }
    let base: f32 = match entry.priority {
        RadioPriority::Ambient => 5.0,
        RadioPriority::Routine => 7.0,
        RadioPriority::Urgent => 9.0,
        RadioPriority::StationWide => 10.0,
        // The klaxon behind it runs a little over eight seconds; the card
        // should still be up when it finishes.
        RadioPriority::RedAlert => 12.0,
    };
    // A PA bulletin is the *least* urgent thing on the radio and the longest
    // thing to listen to - the fanfare in front of it runs nearly nine
    // seconds. Taking the card away four seconds into the jingle would leave
    // the player listening to a punchline they can no longer read.
    if entry.announcement {
        base.max(11.0)
    } else {
        base
    }
}

/// The top banner's root, keyed by the line it shows.
#[derive(Component)]
pub(super) struct RadioBanner(pub(super) u64);

/// The bottom-left stack's root, keyed by everything that changes its layout.
#[derive(Component, Clone, Default, PartialEq)]
pub(super) struct RadioFeed {
    pub(super) lines: Vec<u64>,
    pub(super) missed: u32,
}

#[derive(Component)]
pub(super) struct RadioFeedCard(pub(super) u64);

/// The silent-line note under the crosshair.
#[derive(Component)]
pub(super) struct ActionNote(pub(super) u64);

/// Base colours, keyed by sequence so each card fades on its own clock.
#[derive(Component)]
pub(super) struct RadioCardBackground(pub(super) u64, pub(super) Color);

#[derive(Component)]
pub(super) struct RadioCardText(pub(super) u64, pub(super) Color);

pub(super) fn reset_radio_dispatch(
    mut queue: ResMut<RadioDispatchQueue>,
    mut log_open: ResMut<RadioLogOpen>,
) {
    *queue = RadioDispatchQueue::default();
    *log_open = RadioLogOpen::default();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_radio_dispatch(
    mut commands: Commands,
    time: Res<Time>,
    log: Res<RadioLog>,
    mut queue: ResMut<RadioDispatchQueue>,
    history_open: Query<(), With<RadioHistoryPane>>,
    log_open: Res<RadioLogOpen>,
    settings: Option<Res<crate::settings::Settings>>,
    banners: Query<(Entity, &RadioBanner)>,
    feeds: Query<(Entity, &RadioFeed)>,
    notes: Query<(Entity, &ActionNote)>,
) {
    queue.ingest(&log);
    queue.tick(time.delta_secs());
    queue.start_next();
    // Reading either history is catching up on what was missed.
    if !history_open.is_empty() || log_open.0 {
        queue.missed = 0;
    }

    let banner = queue.banner.as_ref().map(|item| item.entry.sequence);
    if banners.iter().next().map(|(_, shown)| shown.0) != banner {
        for (entity, _) in &banners {
            commands.entity(entity).despawn();
        }
        if let Some(item) = &queue.banner {
            spawn_radio_banner(&mut commands, &item.entry);
        }
    }

    // The overlay already shows these lines; the stack would sit under it.
    let feed = if log_open.0 {
        RadioFeed::default()
    } else {
        RadioFeed {
            lines: queue.feed.iter().map(|item| item.entry.sequence).collect(),
            missed: queue.missed,
        }
    };
    let shown = feeds
        .iter()
        .next()
        .map(|(_, shown)| shown.clone())
        .unwrap_or_default();
    if shown != feed {
        for (entity, _) in &feeds {
            commands.entity(entity).despawn();
        }
        if feed != RadioFeed::default() {
            let key = radio_log_key(settings.as_deref());
            spawn_radio_feed(&mut commands, &queue.feed, feed, key);
        }
    }

    let note = queue.note.as_ref().map(|item| item.entry.sequence);
    if notes.iter().next().map(|(_, shown)| shown.0) != note {
        for (entity, _) in &notes {
            commands.entity(entity).despawn();
        }
        if let Some(item) = &queue.note {
            spawn_action_note(&mut commands, &item.entry);
        }
    }
}

pub(super) fn radio_body_color(entry: &RadioEntry) -> Color {
    match entry.tone {
        RadioTone::Positive => Color::srgb(0.70, 0.93, 0.72),
        RadioTone::Negative => Color::srgb(0.96, 0.78, 0.70),
        RadioTone::Neutral => TEXT,
    }
}

pub(super) fn spawn_radio_banner(commands: &mut Commands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let channel = radio_channel_color(entry.channel);
    let body = radio_body_color(entry);
    let heading = match entry.priority {
        RadioPriority::RedAlert => "RED ALERT".to_string(),
        RadioPriority::StationWide => "BRIDGE PRIORITY".to_string(),
        _ if entry.announcement => "STATION ANNOUNCEMENT".to_string(),
        _ => format!("{}  ·  {}", entry.channel.tag(), entry.channel.label()),
    };
    let speaker = entry.speaker.as_deref().unwrap_or("Open carrier");
    // `>=`, not `==`: a red alert is station-wide traffic too, and reading it
    // as an ordinary department line would be the one card in the game that
    // most needs the treatment losing it.
    let background = if entry.priority >= RadioPriority::StationWide {
        Color::srgba(0.20, 0.07, 0.06, 0.96)
    } else {
        Color::srgba(0.18, 0.10, 0.07, 0.95)
    };

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(64),
                left: px(0),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(40),
            RadioBanner(seq),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|outer| {
            outer
                .spawn((
                    Node {
                        width: px(680),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(14)),
                        row_gap: px(4),
                        border: UiRect::left(px(6)),
                        border_radius: BorderRadius::all(px(7)),
                        ..default()
                    },
                    BackgroundColor(background),
                    BorderColor::all(channel),
                    RadioCardBackground(seq, background),
                ))
                .with_children(|card| {
                    card.spawn((
                        Text::new(heading),
                        TextFont::from_font_size(14.0),
                        TextColor(channel),
                        RadioCardText(seq, channel),
                    ));
                    card.spawn((
                        Text::new(speaker.to_string()),
                        TextFont::from_font_size(15.0),
                        TextColor(TEXT),
                        RadioCardText(seq, TEXT),
                    ));
                    card.spawn((
                        Text::new(entry.text.clone()),
                        TextFont::from_font_size(17.0),
                        TextColor(body),
                        RadioCardText(seq, body),
                    ));
                });
        });
}

/// Rebuilt whole whenever a line arrives, leaves or the missed count moves;
/// each card's fade is keyed to its own line, so a rebuild never re-animates
/// the cards that were already up.
pub(super) fn spawn_radio_feed(
    commands: &mut Commands,
    items: &[DispatchItem],
    feed: RadioFeed,
    key: KeyCode,
) {
    let missed = feed.missed;
    commands
        .spawn((
            // Clear of the push-to-talk indicator, which owns the corner
            // itself (`voice::capture::spawn_transmitting_indicator`).
            Node {
                position_type: PositionType::Absolute,
                bottom: px(52),
                left: px(16),
                width: px(480),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                row_gap: px(6),
                ..default()
            },
            // Routine traffic stays readable around a workstation without
            // covering its controls or stock rows. Urgent banners remain above.
            GlobalZIndex(25),
            feed,
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|column| {
            if missed > 0 {
                column
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(8), px(3)),
                            border_radius: BorderRadius::all(px(5)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.18, 0.15, 0.09, 0.92)),
                    ))
                    .with_children(|chip| {
                        chip.spawn((
                            Text::new(format!(
                                "+{missed} missed  ·  {} for recent radio",
                                crate::settings::key_label(key)
                            )),
                            TextFont::from_font_size(12.0),
                            TextColor(Color::srgb(0.95, 0.85, 0.55)),
                        ));
                    });
            }
            // Oldest on top, newest nearest the screen edge.
            for item in items {
                spawn_feed_card(column, &item.entry);
            }
        });
}

pub(super) fn spawn_feed_card(column: &mut ChildSpawnerCommands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let channel = radio_channel_color(entry.channel);
    let body = radio_body_color(entry);
    let background = Color::srgba(0.05, 0.06, 0.08, 0.90);
    let source = if entry.announcement {
        "PA".to_string()
    } else {
        entry.channel.tag().to_string()
    };
    let heading = match entry.speaker.as_deref() {
        Some(speaker) => format!("{source}  ·  {speaker}"),
        None => source,
    };
    column
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(12), px(8)),
                row_gap: px(2),
                border: UiRect::left(px(4)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(background),
            BorderColor::all(channel),
            RadioCardBackground(seq, background),
            RadioFeedCard(seq),
        ))
        .with_children(|card| {
            card.spawn((
                Text::new(heading),
                TextFont::from_font_size(12.0),
                TextColor(channel),
                RadioCardText(seq, channel),
            ));
            card.spawn((
                Text::new(entry.text.clone()),
                TextFont::from_font_size(14.0),
                TextColor(body),
                RadioCardText(seq, body),
            ));
        });
}

/// Just under the crosshair, where the chemist is already looking when they
/// do the thing it describes.
pub(super) fn spawn_action_note(commands: &mut Commands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let background = Color::srgba(0.05, 0.06, 0.08, 0.75);
    let body = radio_body_color(entry);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: percent(56),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(40),
            ActionNote(seq),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|outer| {
            outer
                .spawn((
                    Node {
                        max_width: px(560),
                        padding: UiRect::axes(px(12), px(5)),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(background),
                    RadioCardBackground(seq, background),
                ))
                .with_children(|note| {
                    note.spawn((
                        Text::new(entry.text.clone()),
                        TextFont::from_font_size(15.0),
                        TextColor(body),
                        RadioCardText(seq, body),
                    ));
                });
        });
}

/// Lines the recent-radio overlay shows; the board keeps the full history.
pub(super) const RADIO_LOG_LINES: usize = 8;

/// The recent-radio overlay is up. Local and never saved. It takes neither the
/// cursor nor the chemist's feet, so it can be read on the move - the moment it
/// exists for is a line that scrolled past while you were across the station.
#[derive(Resource, Default)]
pub(crate) struct RadioLogOpen(pub(crate) bool);

/// Keyed by the newest line drawn, so it redraws only when traffic lands.
#[derive(Component)]
pub(super) struct RadioLogOverlay(pub(super) Option<u64>);

/// Falls back to the [`crate::settings::Bindings`] default before the settings
/// file has loaded.
pub(super) fn radio_log_key(settings: Option<&crate::settings::Settings>) -> KeyCode {
    settings.map_or(KeyCode::KeyM, |settings| settings.bindings.radio_log)
}

pub(super) fn toggle_radio_log(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Option<Res<crate::settings::Settings>>,
    mut open: ResMut<RadioLogOpen>,
) {
    let key = radio_log_key(settings.as_deref());
    if crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::RadioLog,
        keys.just_pressed(key),
    ) {
        open.0 = !open.0;
    }
}

pub(super) fn draw_radio_log(
    mut commands: Commands,
    open: Res<RadioLogOpen>,
    log: Res<RadioLog>,
    settings: Option<Res<crate::settings::Settings>>,
    overlays: Query<(Entity, &RadioLogOverlay)>,
) {
    let newest = log.entries.back().map(|entry| entry.sequence);
    let shown = overlays.iter().next().map(|(_, overlay)| overlay.0);
    if open.0 && shown == Some(newest) {
        return;
    }
    for (entity, _) in &overlays {
        commands.entity(entity).despawn();
    }
    if !open.0 {
        return;
    }
    let key = crate::settings::key_label(radio_log_key(settings.as_deref()));
    let recent = log.entries.len().saturating_sub(RADIO_LOG_LINES);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(56),
                left: px(16),
                width: px(520),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(10)),
                row_gap: px(5),
                border_radius: BorderRadius::all(px(7)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.08, 0.90)),
            GlobalZIndex(45),
            RadioLogOverlay(newest),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|panel| {
            panel.spawn(label(
                format!("RECENT RADIO  ·  {key} to close  ·  full log at the Standing Board"),
                12.0,
                TEXT_DIM,
            ));
            if log.entries.is_empty() {
                panel.spawn(label("Nothing on the wire yet.", 12.0, TEXT_DIM));
            }
            for entry in log.entries.iter().skip(recent) {
                draw_radio_row(panel, entry);
            }
        });
}

pub(super) fn animate_radio_dispatch(
    queue: Res<RadioDispatchQueue>,
    mut banners: Query<(&RadioBanner, &mut Node), Without<RadioFeedCard>>,
    mut feed_cards: Query<(&RadioFeedCard, &mut Node), Without<RadioBanner>>,
    mut backgrounds: Query<(&RadioCardBackground, &mut BackgroundColor)>,
    mut texts: Query<(&RadioCardText, &mut TextColor)>,
) {
    let alpha = |seq: u64| {
        queue
            .shown()
            .find(|item| item.entry.sequence == seq)
            .map_or(0.0, DispatchItem::alpha)
    };
    for (banner, mut node) in &mut banners {
        node.top = px(64.0 - (1.0 - alpha(banner.0)) * 18.0);
    }
    for (card, mut node) in &mut feed_cards {
        node.left = px(-(1.0 - alpha(card.0)) * 24.0);
    }
    for (base, mut color) in &mut backgrounds {
        color.0 = base.1.with_alpha(base.1.alpha() * alpha(base.0));
    }
    for (base, mut color) in &mut texts {
        color.0 = base.1.with_alpha(base.1.alpha() * alpha(base.0));
    }
}

pub(super) fn radio_channel_color(channel: RadioChannel) -> Color {
    match channel {
        RadioChannel::Bridge => Color::srgb(0.96, 0.74, 0.25),
        RadioChannel::Medical => Color::srgb(0.45, 0.76, 0.96),
        RadioChannel::Security => Color::srgb(0.92, 0.34, 0.30),
        RadioChannel::Engineering => Color::srgb(0.94, 0.72, 0.24),
        RadioChannel::Cargo => Color::srgb(0.72, 0.52, 0.29),
        RadioChannel::Service => Color::srgb(0.48, 0.82, 0.43),
        RadioChannel::Lab => Color::srgb(0.65, 0.50, 0.90),
        RadioChannel::Common => Color::srgb(0.70, 0.73, 0.80),
        RadioChannel::Botany => Color::srgb(0.62, 0.86, 0.36),
    }
}

// ---------------------------------------------------------------------------
// Beaker preview
// ---------------------------------------------------------------------------
//
// A live visual of whatever is loaded into a machine's beaker, shared by the
// ChemMaster 5000, Mixing Chamber and Reaction Chamber panels. Every dynamic
// piece (fill height, blended colour, heat glow, hazard flash, bubble
// motion) is repainted every frame by `animate_beaker_previews`, entirely
// independent of `sync_panel`'s despawn/rebuild-on-signature-diff cycle:
// `PanelSignature` carries no temperature signal at all outside the
// Reaction Chamber (`panel_temperature`, tracked only while that panel is
// open), so nothing here can afford to rely on a rebuild to stay current.
