//! Artwork and layout for the title screen.
use accesskit::{Node as AccessNode, Role};
use bevy::a11y::AccessibilityNode;
use bevy::image::{ImageLoaderSettings, ImageSampler};
use bevy::prelude::*;
use bevy::ui::FocusPolicy;

use crate::ui::{label, styled_button_with_node, ButtonTone, ScrollPane, TEXT, TEXT_DIM};

use super::{MenuAction, MenuRoot};

const SHADOW: Color = Color::srgb(0.025, 0.043, 0.066);
const TITLE_ASPECT: f32 = 812.0 / 560.0;

#[derive(Resource)]
pub(super) struct LandingAssets {
    lab: Handle<Image>,
    title: Handle<Image>,
}

#[derive(Component)]
pub(super) struct LandingBackdrop;

pub(super) fn load_assets(mut commands: Commands, assets: Res<AssetServer>) {
    let linear = |settings: &mut ImageLoaderSettings| settings.sampler = ImageSampler::linear();
    commands.insert_resource(LandingAssets {
        lab: assets
            .load_builder()
            .with_settings(linear)
            .load("ui/menu/lab.png"),
        title: assets
            .load_builder()
            .with_settings(linear)
            .load("ui/menu/title.png"),
    });
}

pub(super) fn spawn(
    commands: &mut Commands,
    art: Option<&LandingAssets>,
    confirmation: impl FnOnce(&mut ChildSpawnerCommands),
) {
    let full_window = Node {
        position_type: PositionType::Absolute,
        width: percent(100),
        height: percent(100),
        ..default()
    };
    commands
        .spawn((MenuRoot, full_window.clone(), BackgroundColor(SHADOW)))
        .with_children(|screen| {
            if let Some(art) = art {
                screen.spawn((
                    LandingBackdrop,
                    full_window.clone(),
                    ImageNode::new(art.lab.clone()),
                    FocusPolicy::Pass,
                    Pickable::IGNORE,
                ));
            }
            screen.spawn((
                full_window.clone(),
                BackgroundGradient::from(LinearGradient::to_right(vec![
                    ColorStop::percent(SHADOW, 0),
                    ColorStop::percent(SHADOW.with_alpha(0.98), 25),
                    ColorStop::percent(SHADOW.with_alpha(0.86), 42),
                    ColorStop::percent(SHADOW.with_alpha(0.26), 61),
                    ColorStop::percent(SHADOW.with_alpha(0.0), 80),
                ])),
                FocusPolicy::Pass,
                Pickable::IGNORE,
            ));

            screen
                .spawn((
                    Node {
                        padding: UiRect::axes(vw(6.5), vh(5)),
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                        ..full_window
                    },
                    ScrollPane,
                    ScrollPosition::default(),
                    FocusPolicy::Pass,
                ))
                .with_children(|viewport| {
                    viewport
                        .spawn(Node {
                            width: px(440),
                            max_width: vw(48),
                            flex_shrink: 0.0,
                            margin: UiRect::vertical(Val::Auto),
                            flex_direction: FlexDirection::Column,
                            row_gap: px(18),
                            ..default()
                        })
                        .with_children(|column| {
                            if let Some(art) = art {
                                let mut accessible = AccessNode::new(Role::Image);
                                accessible.set_label("Chem Game");
                                column.spawn((
                                    ImageNode::new(art.title.clone()),
                                    Node {
                                        width: vh(39),
                                        max_width: percent(84),
                                        aspect_ratio: Some(TITLE_ASPECT),
                                        margin: UiRect::bottom(px(5)),
                                        ..default()
                                    },
                                    AccessibilityNode::from(accessible),
                                    Pickable::IGNORE,
                                ));
                            } else {
                                column.spawn(label("Chem Game", 42.0, TEXT));
                            }

                            column
                                .spawn(Node {
                                    width: percent(100),
                                    flex_direction: FlexDirection::Column,
                                    row_gap: px(8),
                                    ..default()
                                })
                                .with_children(|actions| {
                                    confirmation(actions);
                                    actions.spawn(play_choice(
                                        "Solo",
                                        "Start or continue your chemistry career.",
                                        MenuAction::ChooseSolo,
                                        ButtonTone::Primary,
                                    ));
                                    actions.spawn(play_choice(
                                        "Multiplayer",
                                        "Share a lab with up to three friends.",
                                        MenuAction::OpenMultiplayer,
                                        ButtonTone::Choice,
                                    ));
                                });

                            column
                                .spawn(Node {
                                    width: percent(100),
                                    flex_wrap: FlexWrap::Wrap,
                                    column_gap: px(7),
                                    row_gap: px(7),
                                    ..default()
                                })
                                .with_children(|utilities| {
                                    for (text, action) in [
                                        ("Settings", MenuAction::OpenSettings),
                                        ("Credits", MenuAction::OpenCredits),
                                        ("Feedback", MenuAction::RequestFeedback),
                                        ("Quit", MenuAction::Quit),
                                    ] {
                                        utilities.spawn(styled_button_with_node(
                                            text,
                                            action,
                                            ButtonTone::Utility,
                                            Node {
                                                min_height: px(38),
                                                padding: UiRect::axes(px(12), px(6)),
                                                justify_content: JustifyContent::Center,
                                                align_items: AlignItems::Center,
                                                border: UiRect::all(px(1)),
                                                border_radius: BorderRadius::all(px(5)),
                                                ..default()
                                            },
                                        ));
                                    }
                                });

                            column.spawn(label(
                                "Arrows / D-pad to move, Enter / A to select",
                                11.0,
                                TEXT_DIM,
                            ));
                        });
                });
        });
}

fn play_choice(title: &str, detail: &str, action: MenuAction, tone: ButtonTone) -> impl Bundle {
    (
        Button,
        Node {
            width: percent(100),
            min_height: px(67),
            padding: UiRect::axes(px(17), px(10)),
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::FlexStart,
            row_gap: px(3),
            border: UiRect {
                left: px(3),
                ..UiRect::all(px(1))
            },
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor::default(),
        BorderColor::default(),
        tone,
        action,
        children![
            label(title.to_owned(), 20.0, TEXT),
            label(detail.to_owned(), 13.0, TEXT.with_alpha(0.86)),
        ],
    )
}

/// Cover the window without distorting the crew. When the window is narrower
/// than the art, favor the right side where the characters are staged.
pub(super) fn fit_backdrop(
    images: Option<Res<Assets<Image>>>,
    mut backdrops: Query<(&ComputedNode, &mut ImageNode), With<LandingBackdrop>>,
) {
    let Some(images) = images else { return };
    for (node, mut backdrop) in &mut backdrops {
        let Some(image) = images.get(&backdrop.image) else {
            continue;
        };
        let window = node.size();
        if window.min_element() <= 0.0 {
            continue;
        }
        let texture = image.size().as_vec2();
        let ratio = window / texture;
        let crop = window / ratio.max_element();
        let inset = (texture - crop).max(Vec2::ZERO) * Vec2::new(0.72, 0.40);
        let rect = Rect::from_corners(inset, (inset + crop).min(texture));
        if backdrop.rect != Some(rect) {
            backdrop.rect = Some(rect);
        }
    }
}
