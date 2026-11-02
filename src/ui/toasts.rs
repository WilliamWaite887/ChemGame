//! Toast notifications.

use super::*;

#[derive(Component)]
pub(super) struct Toast(pub(super) Timer);

/// Something worth interrupting for.
///
/// A message rather than a direct spawn so that [`show_toasts`] is the only
/// thing that ever puts one on screen. Despawning through `Commands` is
/// deferred, so two spawners in the same frame - a recipe discovered as the
/// shift ends, or a reaction cascade discovering two at once - would each see a
/// stale "no toasts exist" and stack their cards at the same position.
#[derive(Message)]
pub(super) struct ShowToast {
    pub(super) kicker: &'static str,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) background: Color,
}

/// Puts up at most one card per frame.
///
/// One at a time on purpose: two moments worth interrupting for that land
/// together are still one interruption, and stacked cards would cover the room.
/// The newest wins, because it is the one describing what just happened.
pub(super) fn show_toasts(
    mut commands: Commands,
    mut requests: MessageReader<ShowToast>,
    existing: Query<Entity, With<Toast>>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    for toast in &existing {
        commands.entity(toast).despawn();
    }
    spawn_toast(
        &mut commands,
        request.kicker,
        request.title.clone(),
        request.subtitle.clone(),
        request.background,
    );
}

pub(super) fn spawn_toast(
    commands: &mut Commands,
    kicker: &'static str,
    title: String,
    subtitle: String,
    background: Color,
) {
    let kicker_text = kicker.to_string();
    let kicker_color = Color::srgb(0.95, 0.88, 0.45);

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: percent(22),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Toast(Timer::from_seconds(4.5, TimerMode::Once)),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|toast| {
            toast
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(22), px(12)),
                        row_gap: px(3),
                        border_radius: BorderRadius::all(px(6)),
                        ..default()
                    },
                    BackgroundColor(background),
                ))
                .with_children(|card| {
                    card.spawn(label(kicker_text, 12.0, kicker_color));
                    card.spawn(label(title, 20.0, TEXT));
                    card.spawn(label(subtitle, 12.0, TEXT_DIM));
                });
        });
}

/// A brief banner when a recipe is worked out.
///
/// The radio carries it too, but the radio is a slow feed you might be looking
/// away from - and discovering a recipe is the one moment that deserves to
/// interrupt.
pub(super) fn announce_discoveries(
    mut discovered: MessageReader<RecipeDiscovered>,
    mut toasts: MessageWriter<ShowToast>,
) {
    for event in discovered.read() {
        toasts.write(ShowToast {
            kicker: "RECIPE RECORDED",
            title: event.name.clone(),
            subtitle: "Added to your reference book (B)".to_string(),
            background: Color::srgba(0.10, 0.20, 0.13, 0.94),
        });
    }
}

/// What the sign toast last said, so it only fires on an actual change.
///
/// A resource rather than the `Local<Option<bool>>` it was, for the reason
/// `LastPanel` is one: a `Local` cannot be reset from outside, so a session
/// that ended with the sign down left `Some(false)` behind and the *next*
/// session announced itself as "back open" on its first frame.
#[derive(Resource, Default)]
pub struct LastSignState(Option<(bool, bool)>);

/// Toasts when the sign flips or the shift is called.
///
/// Watches `Shift` from `Update` rather than the messages themselves, because
/// this runs on both ends - a joined chemist needs to notice their partner
/// flipping the sign too, and only the replicated resource reaches them, not
/// the client message that caused it.
pub(super) fn announce_accepting_toggle(
    shift: Res<Shift>,
    mut announced: ResMut<LastSignState>,
    mut toasts: MessageWriter<ShowToast>,
) {
    let now = (shift.accepting_orders, shift.called);
    if announced.0 == Some(now) {
        return;
    }
    // Don't toast the very first frame - that would just announce "open" the
    // instant every session starts.
    let first_run = announced.0.is_none();
    announced.0 = Some(now);
    if first_run {
        return;
    }

    let (kicker, subtitle, background) = match now {
        // Called takes precedence over the sign: the sign is necessarily down
        // for a shift to be called at all, so reporting "closed" here would be
        // announcing the lesser half of what just happened.
        (_, true) => (
            "SHIFT OVER",
            format!(
                "Shift {} closed out. Debrief at the board.",
                shift.shift_number
            ),
            Color::srgba(0.12, 0.16, 0.24, 0.94),
        ),
        (true, false) => (
            "OPEN",
            "Taking requests again.".to_string(),
            Color::srgba(0.10, 0.20, 0.13, 0.94),
        ),
        (false, false) => (
            "CLOSED",
            "Not accepting requests for a while.".to_string(),
            Color::srgba(0.18, 0.15, 0.09, 0.94),
        ),
    };

    toasts.write(ShowToast {
        kicker,
        title: "Chemistry".to_string(),
        subtitle,
        background,
    });
}

pub(super) fn expire_toasts(
    mut commands: Commands,
    time: Res<Time>,
    mut toasts: Query<(Entity, &mut Toast)>,
) {
    for (entity, mut toast) in &mut toasts {
        if toast.0.tick(time.delta()).just_finished() {
            commands.entity(entity).despawn();
        }
    }
}

// ---------------------------------------------------------------------------
// Two-hand hotbar
// ---------------------------------------------------------------------------
