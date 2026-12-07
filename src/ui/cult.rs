//! Persistent text nodes for the public finale; independent of machine panels.
use crate::cult::presentation::{RitualPhase, RitualPresentation};
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct RitualHud;
#[derive(Component)]
pub(crate) struct RitualHudText;

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        sync_hud.after(crate::cult::presentation::sync_presentation),
    );
}

pub(crate) fn sync_hud(
    mut commands: Commands,
    state: Res<State<crate::AppState>>,
    presentation: Query<&RitualPresentation>,
    roots: Query<Entity, With<RitualHud>>,
    mut labels: Query<(&mut Text, &mut TextColor), With<RitualHudText>>,
    mut vitals: Query<&mut Node, With<super::VitalsPanel>>,
    mut rails: Query<
        &mut Node,
        (
            With<super::MachineReferenceRail>,
            Without<super::VitalsPanel>,
        ),
    >,
    windows: Query<&Window>,
) {
    let finale = (*state.get() == crate::AppState::Playing)
        .then(|| {
            presentation
                .iter()
                .find(|state| state.phase == RitualPhase::Finale)
        })
        .flatten();
    // Leave both the condition bars and the fixed rite card readable.
    let bottom = px(if finale.is_some() { 160 } else { 16 });
    for mut node in &mut vitals {
        if node.bottom != bottom {
            node.bottom = bottom;
        }
    }
    let small_finale = windows
        .iter()
        .next()
        .filter(|window| finale.is_some() && window.height() <= 800.0);
    let alignment = if small_finale.is_some() {
        AlignSelf::FlexStart
    } else {
        AlignSelf::Center
    };
    let max_height =
        small_finale.map_or(Val::Auto, |window| px((window.height() - 384.0).max(180.0)));
    for mut node in &mut rails {
        if node.align_self != alignment {
            node.align_self = alignment;
        }
        if node.max_height != max_height {
            node.max_height = max_height;
        }
    }
    let Some(finale) = finale else {
        for root in &roots {
            commands.entity(root).despawn();
        }
        return;
    };
    let caption = format!(
        "CHAPEL RITE\nTime remaining: {}:{:02}\nSeal: {} / {} u",
        finale.seconds_left / 60,
        finale.seconds_left % 60,
        finale.treated.as_f32(),
        finale.needed.as_f32()
    );
    let color = if finale.seconds_left <= 30 {
        Color::srgb(1.0, 0.32, 0.28)
    } else if finale.seconds_left <= 60 {
        Color::srgb(1.0, 0.72, 0.25)
    } else {
        super::TEXT
    };
    if roots.is_empty() {
        commands
            .spawn((
                RitualHud,
                Pickable::IGNORE,
                super::projected::AvoidProjected,
                Node {
                    position_type: PositionType::Absolute,
                    right: px(16),
                    bottom: px(52),
                    width: px(300),
                    padding: UiRect::all(px(12)),
                    ..default()
                },
                BackgroundColor(super::PANEL_BG),
                GlobalZIndex(35),
                crate::until_we_leave_the_lab(),
            ))
            .with_children(|parent| {
                parent.spawn((
                    RitualHudText,
                    Pickable::IGNORE,
                    Text::new(caption),
                    TextFont {
                        font_size: FontSize::Px(18.0),
                        ..default()
                    },
                    TextColor(color),
                ));
            });
    } else {
        for (mut text, mut text_color) in &mut labels {
            if text.0 != caption {
                text.0.clone_from(&caption);
            }
            if text_color.0 != color {
                text_color.0 = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::CampaignId;
    use chem_sim::Units;

    #[test]
    fn cult_hud_late_join_updates_text_in_place_and_removes_on_resolution_or_exit() {
        let mut app = App::new();
        app.insert_resource(State::new(crate::AppState::Playing))
            .add_systems(Update, sync_hud);
        let public = app
            .world_mut()
            .spawn(RitualPresentation {
                campaign: CampaignId(1),
                phase: RitualPhase::Finale,
                seconds_left: 94,
                treated: Units::whole(7),
                needed: Units::whole(40),
            })
            .id();
        let vitals = app
            .world_mut()
            .spawn((super::super::VitalsPanel, Node::default()))
            .id();
        let rail = app
            .world_mut()
            .spawn((
                super::super::MachineReferenceRail,
                Node {
                    align_self: AlignSelf::Center,
                    ..default()
                },
            ))
            .id();
        app.world_mut().spawn(Window {
            resolution: (1280, 720).into(),
            ..default()
        });
        app.update();
        assert_eq!(app.world().get::<Node>(vitals).unwrap().bottom, px(160));
        assert_eq!(
            app.world().get::<Node>(rail).unwrap().align_self,
            AlignSelf::FlexStart
        );
        assert_eq!(app.world().get::<Node>(rail).unwrap().max_height, px(336));
        let text_entity = app
            .world_mut()
            .query_filtered::<Entity, With<RitualHudText>>()
            .single(app.world())
            .unwrap();
        assert!(app
            .world()
            .get::<Text>(text_entity)
            .unwrap()
            .0
            .contains("1:34"));
        assert!(app
            .world()
            .get::<Text>(text_entity)
            .unwrap()
            .0
            .contains("7 / 40 u"));
        let node = app
            .world_mut()
            .query_filtered::<&Node, With<RitualHud>>()
            .single(app.world())
            .unwrap();
        assert_eq!(node.right, px(16));
        assert_eq!(node.bottom, px(52));
        assert_eq!(node.width, px(300));
        app.world_mut()
            .get_mut::<RitualPresentation>(public)
            .unwrap()
            .seconds_left = 30;
        app.world_mut()
            .get_mut::<RitualPresentation>(public)
            .unwrap()
            .treated = Units::whole(16);
        app.update();
        assert!(app
            .world()
            .get::<Text>(text_entity)
            .unwrap()
            .0
            .contains("0:30"));
        assert!(app
            .world()
            .get::<Text>(text_entity)
            .unwrap()
            .0
            .contains("16 / 40 u"));
        assert_eq!(
            app.world().get::<TextColor>(text_entity).unwrap().0,
            Color::srgb(1.0, 0.32, 0.28)
        );
        app.world_mut().despawn(public);
        app.update();
        assert!(app.world().get_entity(text_entity).is_err());
        assert_eq!(app.world().get::<Node>(vitals).unwrap().bottom, px(16));
        assert_eq!(
            app.world().get::<Node>(rail).unwrap().align_self,
            AlignSelf::Center
        );
        assert_eq!(app.world().get::<Node>(rail).unwrap().max_height, Val::Auto);
        app.world_mut().spawn(RitualPresentation {
            campaign: CampaignId(1),
            phase: RitualPhase::Finale,
            seconds_left: 9,
            treated: Units::ZERO,
            needed: Units::whole(40),
        });
        app.update();
        app.insert_resource(State::new(crate::AppState::MainMenu));
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<RitualHud>>()
                .iter(app.world())
                .count(),
            0
        );
    }
}
