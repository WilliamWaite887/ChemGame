//! The character creator: species, gender, hair and colours, worn by a preview
//! standing in the menu's chemistry bay.
//!
//! Opened between naming a save and starting it (solo and host), on loading a
//! save that has no look for this account, and for a guest whose host's save
//! has none for them. What it builds becomes [`ChosenLook`], which the
//! authority gives the chemist and keeps in the save under the account.

use std::time::Duration;

use bevy::prelude::*;

use super::backdrop::{self, MenuEnvironment};
use super::{
    menu_panel_shell, MenuAction, MenuReturn, MenuRoot, MenuScreen, PendingMode, PendingNewCareer,
};
use crate::arc::CampaignChoice;
use crate::character_animation::CharacterAnimation;
use crate::crew::appearance::{CrewSpecies, HAIR_COLORS};
use crate::crew::CrewAppearance;
use crate::net::lobby::{LobbyCommand, LobbyIntent};
use crate::net::LaunchMode;
use crate::player::{ChemistAssets, ChosenLook, WornLook};
use crate::saves::SaveSlot;
use crate::ui::{
    button, label, row, styled_button, wrap_row, ButtonTone, Selected, BUTTON_ACTIVE, TEXT_DIM,
};
use crate::AppState;

/// The look being built, and where the creator goes when it is done.
#[derive(Resource)]
pub(super) struct Creator {
    pub(super) look: CrewAppearance,
    then: Then,
    back: Back,
}

pub(super) enum Then {
    /// Open this save, solo or hosted as `PendingMode` says.
    Start {
        slot: SaveSlot,
        campaign: Option<CampaignChoice>,
    },
    /// A guest takes their seat in the lobby they joined.
    Lobby,
}

pub(super) enum Back {
    /// Back to naming the new save, with the name already typed.
    NameCareer {
        back: Option<MenuScreen>,
        draft: String,
        campaign: Option<CampaignChoice>,
    },
    Save,
    /// A guest backing out leaves the lobby.
    LeaveLobby,
}

pub(super) fn open(commands: &mut Commands, then: Then, back: Back, screen: &mut NextState<MenuScreen>) {
    commands.insert_resource(Creator {
        look: CrewAppearance::random(),
        then,
        back,
    });
    screen.set(MenuScreen::CharacterCreator);
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CreatorAction {
    Species(CrewSpecies),
    Gender(CrewSpecies),
    HairStyle(u8),
    HairColor(u8),
    Skin(u8),
    Done,
}

impl CreatorAction {
    fn apply(self, look: &mut CrewAppearance) {
        match self {
            // "Human" keeps the gender already picked.
            Self::Species(species) if species.is_human() && look.species.is_human() => {}
            Self::Species(species) | Self::Gender(species) => look.species = species,
            Self::HairStyle(style) => look.hair_style = style,
            Self::HairColor(color) => look.hair_color = color,
            Self::Skin(tone) => look.skin_tone = tone,
            Self::Done => {}
        }
        let skins = look.species.skin_palette().len() as u8;
        look.skin_tone = look.skin_tone.min(skins - 1);
    }
}

/// The preview's scene root, below the menu backdrop.
#[derive(Component)]
pub(super) struct Preview;

fn render(commands: &mut Commands, creator: &Creator) {
    let look = creator.look;
    let subtitle = match &creator.then {
        Then::Start { slot, .. } => slot.name().to_string(),
        Then::Lobby => String::new(),
    };
    menu_panel_shell(commands, MenuRoot, "Your chemist", &subtitle, |panel| {
        section(panel, "Species", |row| {
            for (name, species) in [
                ("Human", CrewSpecies::HumanMasculine),
                ("Brine", CrewSpecies::Brine),
                ("Veil", CrewSpecies::Veil),
                ("Cairn", CrewSpecies::Cairn),
                ("Loop", CrewSpecies::Loop),
            ] {
                let selected = if species.is_human() {
                    look.species.is_human()
                } else {
                    look.species == species
                };
                option(row, name, CreatorAction::Species(species), selected);
            }
        });
        if look.species.is_human() {
            section(panel, "Gender", |row| {
                for (name, species) in [
                    ("Masculine", CrewSpecies::HumanMasculine),
                    ("Feminine", CrewSpecies::HumanFeminine),
                ] {
                    option(row, name, CreatorAction::Gender(species), look.species == species);
                }
            });
            section(panel, "Hair", |row| {
                for (style, name) in look.species.hair_styles().iter().enumerate() {
                    let style = style as u8;
                    option(row, name, CreatorAction::HairStyle(style), look.hair_style == style);
                }
            });
            section(panel, "Hair colour", |row| {
                for (color, rgb) in HAIR_COLORS.iter().enumerate() {
                    let color = color as u8;
                    swatch(row, *rgb, CreatorAction::HairColor(color), look.hair_color == color);
                }
            });
        }
        let skin = if look.species.is_human() {
            "Skin"
        } else {
            "Colour"
        };
        section(panel, skin, |row| {
            for (tone, rgb) in look.species.skin_palette().iter().enumerate() {
                let tone = tone as u8;
                swatch(row, *rgb, CreatorAction::Skin(tone), look.skin_tone == tone);
            }
        });
        panel.spawn(row()).with_children(|row| {
            row.spawn(styled_button("Done", CreatorAction::Done, ButtonTone::Primary));
            // A menu Back, so Escape and the controller's B find it.
            row.spawn(button("Back", MenuAction::Back));
        });
    });
}

fn section(panel: &mut ChildSpawnerCommands, title: &str, body: impl FnOnce(&mut ChildSpawnerCommands)) {
    panel.spawn(label(title, 14.0, TEXT_DIM));
    panel.spawn(wrap_row()).with_children(body);
}

fn option(row: &mut ChildSpawnerCommands, name: &str, action: CreatorAction, selected: bool) {
    let mut option = row.spawn(button(name, action));
    if selected {
        option.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
    }
}

fn swatch(row: &mut ChildSpawnerCommands, rgb: [f32; 3], action: CreatorAction, selected: bool) {
    let mut swatch = row.spawn(button("", action));
    if selected {
        swatch.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
    }
    swatch.with_children(|button| {
        button.spawn((
            Node {
                width: px(22),
                height: px(22),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgb(rgb[0], rgb[1], rgb[2])),
        ));
    });
}

pub(super) fn show_creator_screen(mut commands: Commands, creator: Res<Creator>) {
    render(&mut commands, &creator);
}

pub(super) fn refresh_creator_screen(
    mut commands: Commands,
    creator: Res<Creator>,
    roots: Query<Entity, With<MenuRoot>>,
) {
    if !creator.is_changed() {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render(&mut commands, &creator);
}

/// `handle_menu_clicks`' half: the creator's Back is a [`MenuAction::Back`].
pub(super) fn go_back(
    creator: &Creator,
    pending_new: &mut PendingNewCareer,
    intent: &mut LobbyIntent,
    return_to: &mut MenuReturn,
    app_state: &mut NextState<AppState>,
    screen: &mut NextState<MenuScreen>,
) {
    match &creator.back {
        Back::NameCareer {
            back,
            draft,
            campaign,
        } => {
            *pending_new = PendingNewCareer {
                back: *back,
                draft: draft.clone(),
                campaign: *campaign,
                ..default()
            };
            screen.set(MenuScreen::NameCareer);
        }
        Back::Save => screen.set(MenuScreen::Save),
        Back::LeaveLobby => {
            intent.0 = Some(LobbyCommand::Leave);
            return_to.0 = Some(MenuScreen::Multiplayer);
            app_state.set(AppState::MainMenu);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_creator_clicks(
    buttons: Query<(&Interaction, &CreatorAction), Changed<Interaction>>,
    mut commands: Commands,
    mut creator: ResMut<Creator>,
    pending: Res<PendingMode>,
    mut mode: ResMut<LaunchMode>,
    mut chosen: ResMut<ChosenLook>,
    mut app_state: ResMut<NextState<AppState>>,
    mut screen: ResMut<NextState<MenuScreen>>,
) {
    let clicked: Vec<CreatorAction> = buttons
        .iter()
        .filter(|(interaction, _)| **interaction == Interaction::Pressed)
        .map(|(_, action)| *action)
        .collect();
    for action in clicked {
        match action {
            CreatorAction::Done => {
                chosen.0 = Some(creator.look);
                match &creator.then {
                    Then::Start { slot, campaign } => {
                        if pending.0 == LaunchMode::Singleplayer
                            && campaign.is_none()
                            && matches!(&creator.back, Back::NameCareer { .. })
                        {
                            commands.init_resource::<crate::ui::NewSoloCareer>();
                        }
                        super::start(
                            &mut commands,
                            slot.clone(),
                            pending.0,
                            *campaign,
                            &mut mode,
                            &mut app_state,
                            &mut screen,
                        );
                    }
                    Then::Lobby => {
                        commands.remove_resource::<crate::net::steam::NeedsLook>();
                        screen.set(MenuScreen::Lobby);
                    }
                }
            }
            look => {
                // Only a real change redraws, so a click on the option already
                // chosen does not rebuild the screen or the preview.
                let mut next = creator.look;
                look.apply(&mut next);
                if next != creator.look {
                    creator.look = next;
                }
            }
        }
    }
}

/// Stands the look in the bay: rebuilt whenever it changes, since a species
/// is a different scene and a colour a different material.
pub(super) fn update_preview(
    mut commands: Commands,
    creator: Res<Creator>,
    assets: Option<Res<ChemistAssets>>,
    previews: Query<Entity, With<Preview>>,
    environment: Query<Entity, With<MenuEnvironment>>,
) {
    let (Some(assets), Ok(environment)) = (assets, environment.single()) else {
        return;
    };
    if !creator.is_changed() && !previews.is_empty() {
        return;
    }
    for preview in &previews {
        commands.entity(preview).despawn();
    }
    commands.spawn((
        Name::new("character creator preview"),
        Preview,
        WorldAssetRoot(assets.model(creator.look.species).scene.clone()),
        Transform::from_translation(backdrop::PREVIEW_ROOT)
            .with_rotation(Quat::from_rotation_y(backdrop::PREVIEW_YAW)),
        Visibility::default(),
        WornLook(creator.look),
        ChildOf(environment),
    ));
}

/// Idles the preview rather than leaving it in its bind pose.
pub(super) fn animate_preview(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    creator: Res<Creator>,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    previews: Query<(), With<Preview>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, mut player) in &mut players {
        if !parents
            .iter_ancestors(entity)
            .any(|ancestor| previews.contains(ancestor))
        {
            continue;
        }
        let idle = assets.animation_nodes()[CharacterAnimation::Idle as usize];
        let mut transitions = AnimationTransitions::new();
        transitions.play(&mut player, idle, Duration::ZERO).repeat();
        commands.entity(entity).insert((
            AnimationGraphHandle(assets.model(creator.look.species).animation_graph.clone()),
            transitions,
        ));
    }
}

pub(super) fn clear_preview(mut commands: Commands, previews: Query<Entity, With<Preview>>) {
    for preview in &previews {
        commands.entity(preview).despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creator_queries_are_disjoint_at_runtime() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((
            handle_creator_clicks,
            refresh_creator_screen,
            update_preview,
            animate_preview,
            clear_preview,
            backdrop::frame_creator,
            backdrop::frame_bay,
        ));
        schedule.initialize(&mut world).unwrap();
    }

    #[test]
    fn choosing_human_keeps_the_gender_and_every_colour_stays_in_its_palette() {
        let mut look = CrewAppearance {
            species: CrewSpecies::HumanFeminine,
            ..default()
        };
        CreatorAction::Species(CrewSpecies::HumanMasculine).apply(&mut look);
        assert_eq!(look.species, CrewSpecies::HumanFeminine);
        CreatorAction::Species(CrewSpecies::Cairn).apply(&mut look);
        assert_eq!(look.species, CrewSpecies::Cairn);
        CreatorAction::Species(CrewSpecies::HumanMasculine).apply(&mut look);
        assert_eq!(look.species, CrewSpecies::HumanMasculine);
        CreatorAction::Skin(250).apply(&mut look);
        assert!((look.skin_tone as usize) < look.species.skin_palette().len());
    }
}
