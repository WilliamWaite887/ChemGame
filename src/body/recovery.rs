//! Local blackout over the authority's replicated Medical recovery countdown.

use bevy::prelude::*;

use super::{Body, MedbayRetrieval, MEDBAY_FADE_SECONDS, MEDBAY_SECONDS};
use crate::{player::LocalPlayer, AppState};

pub(super) fn register(app: &mut App) {
    app.add_systems(OnEnter(AppState::Playing), build_overlay)
        .add_systems(
            Update,
            present_recovery
                .after(super::run_medbay_retrieval)
                .after(crate::player::follow_chemist)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[derive(Component, Default)]
struct RecoveryOverlay {
    alpha: f32,
}

#[derive(Component)]
struct RecoveryText;

fn build_overlay(mut commands: Commands) {
    commands
        .spawn((
            RecoveryOverlay::default(),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
            BackgroundColor(Color::NONE),
            Visibility::Hidden,
            // Cover the HUD and chemical effects as well as the scene.
            GlobalZIndex(1003),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|root| {
            root.spawn((
                RecoveryText,
                Text::new(""),
                TextFont::from_font_size(28.0),
                TextColor(Color::WHITE),
                TextLayout::justify(Justify::Center),
            ));
        });
}

fn present_recovery(
    time: Res<Time>,
    paused: Option<Res<crate::settings::Paused>>,
    players: Query<(&Body, Option<&MedbayRetrieval>), With<LocalPlayer>>,
    mut overlays: Query<(&mut RecoveryOverlay, &mut BackgroundColor, &mut Visibility)>,
    mut labels: Query<(&mut Text, &mut TextColor), With<RecoveryText>>,
) {
    let player = players.single().ok();
    let collapsed = player.is_some_and(|(body, _)| body.0.collapsed);
    for (mut overlay, mut background, mut visibility) in &mut overlays {
        if player.is_none() {
            // Disconnect/session teardown must not leave a lingering blackout.
            overlay.alpha = 0.0;
        } else if collapsed {
            overlay.alpha = (overlay.alpha + time.delta_secs() / MEDBAY_FADE_SECONDS).min(1.0);
        } else {
            overlay.alpha = (overlay.alpha - time.delta_secs() / MEDBAY_FADE_SECONDS).max(0.0);
        }
        background.0 = Color::srgba(0.0, 0.0, 0.0, overlay.alpha);
        // Escape/settings remain usable during recovery, including in co-op
        // where pausing does not stop the authority's countdown.
        *visibility = if overlay.alpha > 0.0 && !paused.as_deref().is_some_and(|p| p.0) {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        for (mut text, mut color) in &mut labels {
            let remaining = player.and_then(|(_, retrieval)| retrieval).map(|r| r.0);
            text.0 = if !collapsed {
                String::new()
            } else if overlay.alpha < 1.0 || remaining.is_none_or(|r| r > MEDBAY_SECONDS) {
                "Medical recovery".into()
            } else {
                let seconds = remaining
                    .unwrap_or(MEDBAY_SECONDS)
                    .ceil()
                    .clamp(1.0, MEDBAY_SECONDS) as u32;
                format!("Respawning in Medical\n{seconds}")
            };
            color.0 = Color::srgba(0.90, 0.94, 1.0, overlay.alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::settings::Paused>()
            .add_systems(Startup, build_overlay)
            .add_systems(Update, present_recovery);
        app.update();
        app
    }

    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    fn alpha(app: &mut App) -> f32 {
        app.world_mut()
            .query::<&RecoveryOverlay>()
            .single(app.world())
            .unwrap()
            .alpha
    }

    fn label(app: &mut App) -> String {
        app.world_mut()
            .query_filtered::<&Text, With<RecoveryText>>()
            .single(app.world())
            .unwrap()
            .0
            .clone()
    }

    #[test]
    fn recovery_fades_counts_down_and_reveals_the_recovered_player() {
        let mut app = app();
        // A remote client has LocalPlayer and replicated data, no Chemist.
        let player = app
            .world_mut()
            .spawn((
                LocalPlayer,
                Body(chem_sim::Vitals {
                    collapsed: true,
                    ..default()
                }),
                MedbayRetrieval(5.65),
            ))
            .id();
        advance(&mut app, 0.325);
        assert!((alpha(&mut app) - 0.5).abs() < 0.001);
        app.world_mut()
            .get_mut::<MedbayRetrieval>(player)
            .unwrap()
            .0 = 5.0;
        advance(&mut app, 0.325);
        assert_eq!(alpha(&mut app), 1.0);
        assert_eq!(label(&mut app), "Respawning in Medical\n5");
        app.world_mut()
            .get_mut::<MedbayRetrieval>(player)
            .unwrap()
            .0 = 1.0;
        advance(&mut app, 0.1);
        assert_eq!(label(&mut app), "Respawning in Medical\n1");
        // Never reveal the old location just because a predicted clock expires.
        app.world_mut()
            .get_mut::<MedbayRetrieval>(player)
            .unwrap()
            .0 = 0.0;
        advance(&mut app, 1.0);
        assert_eq!(alpha(&mut app), 1.0);
        // Authority recovery or a teammate's healing releases the blackout.
        app.world_mut()
            .entity_mut(player)
            .insert(Body::default())
            .remove::<MedbayRetrieval>();
        advance(&mut app, 0.325);
        assert!((alpha(&mut app) - 0.5).abs() < 0.001);
        advance(&mut app, 0.325);
        assert_eq!(alpha(&mut app), 0.0);
        assert!(label(&mut app).is_empty());
    }

    #[test]
    fn recovery_only_covers_the_local_player_and_clears_on_disconnect() {
        let mut app = app();
        app.world_mut().spawn((
            Body(chem_sim::Vitals {
                collapsed: true,
                ..default()
            }),
            MedbayRetrieval(5.0),
        ));
        advance(&mut app, 1.0);
        assert_eq!(alpha(&mut app), 0.0);
        let local = app
            .world_mut()
            .spawn((
                LocalPlayer,
                Body(chem_sim::Vitals {
                    collapsed: true,
                    ..default()
                }),
            ))
            .id();
        advance(&mut app, 1.0);
        assert_eq!(alpha(&mut app), 1.0);
        app.world_mut().resource_mut::<crate::settings::Paused>().0 = true;
        advance(&mut app, 0.0);
        assert_eq!(
            *app.world_mut()
                .query_filtered::<&Visibility, With<RecoveryOverlay>>()
                .single(app.world())
                .unwrap(),
            Visibility::Hidden
        );
        app.world_mut().despawn(local);
        advance(&mut app, 0.0);
        assert_eq!(alpha(&mut app), 0.0);
    }
}
