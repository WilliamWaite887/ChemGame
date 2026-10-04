//! Loads the chemistry data files into a [`ChemDb`] resource.
//!
//! The files go through bevy's asset pipeline rather than `include_str!` so
//! recipes, hints and overdose thresholds can be tuned without a recompile.
//! Bevy picks loaders by *full* extension — everything after the first dot —
//! which is why the files are named `chem.reagents.ron` and
//! `chem.reactions.ron` rather than plain `reagents.ron`.

use bevy::prelude::*;
use bevy_common_assets::ron::RonAssetPlugin;
use chem_sim::{ChemData, ReactionDef, ReagentDef};
use serde::Deserialize;

use crate::AppState;

pub struct ChemDataPlugin;

impl Plugin for ChemDataPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            RonAssetPlugin::<ReagentList>::new(&["reagents.ron"]),
            RonAssetPlugin::<ReactionList>::new(&["reactions.ron"]),
        ))
        .add_systems(Startup, start_loading)
        .add_systems(Update, finish_loading.run_if(in_state(AppState::Loading)));
    }
}

#[derive(Asset, TypePath, Deserialize)]
#[serde(transparent)]
pub struct ReagentList(pub Vec<ReagentDef>);

#[derive(Asset, TypePath, Deserialize)]
#[serde(transparent)]
pub struct ReactionList(pub Vec<ReactionDef>);

/// Every reagent and reaction in the game.
#[derive(Resource, Deref)]
pub struct ChemDb(pub ChemData);

#[derive(Resource)]
struct PendingChemData {
    reagents: Handle<ReagentList>,
    reactions: Handle<ReactionList>,
}

fn start_loading(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(PendingChemData {
        reagents: assets.load("data/chem.reagents.ron"),
        reactions: assets.load("data/chem.reactions.ron"),
    });
}

#[allow(clippy::too_many_arguments)]
fn finish_loading(
    mut commands: Commands,
    pending: Res<PendingChemData>,
    mut reagent_lists: ResMut<Assets<ReagentList>>,
    mut reaction_lists: ResMut<Assets<ReactionList>>,
    mut next: ResMut<NextState<AppState>>,
    from_args: Option<Res<crate::net::LaunchedFromArgs>>,
    mode: Res<crate::net::LaunchMode>,
    acceptance: Option<Res<crate::legal::Acceptance>>,
    first_run: Option<Res<crate::tutorial::first_run::FirstRun>>,
) {
    // Asset reads finish independently. Removing the first result before the
    // other exists permanently loses it and leaves startup on Loading.
    if !reagent_lists.contains(&pending.reagents) || !reaction_lists.contains(&pending.reactions) {
        return;
    }
    let (Some(reagents), Some(reactions)) = (
        reagent_lists.remove(&pending.reagents),
        reaction_lists.remove(&pending.reactions),
    ) else {
        return;
    };

    match ChemData::from_defs(reagents.0, reactions.0) {
        Ok(data) => {
            info!(
                "chemistry loaded: {} reagents ({} dispensable), {} reactions",
                data.reagents.len(),
                data.reagents.dispensable().count(),
                data.reactions.len()
            );
            commands.insert_resource(ChemDb(data));
            commands.remove_resource::<PendingChemData>();
            // The menu needs the chemistry loaded before it can show a save's
            // recipe count, so it opens here rather than at startup.
            let (first, destination) = next_state_after_loading(
                from_args.is_some(),
                *mode,
                acceptance.is_some_and(|accepted| accepted.0),
                crate::legal::pre_release_enabled(),
            );
            let (first, destination) = first_training_route(
                first,
                destination,
                first_run.as_ref().is_some_and(|first| first.pending()),
            );
            // Remembered before the gates intercept, because it cannot be
            // re-derived afterwards — see `legal::LaunchDestination`.
            commands.insert_resource(crate::legal::LaunchDestination(destination));
            next.set(first);
        }
        Err(error) => {
            // Bad data is a content bug, not something to limp along with:
            // every recipe downstream would misbehave in confusing ways.
            panic!("chemistry data is invalid: {error}");
        }
    }
}

/// The agreement and notice retain priority; a fresh launch then enters the
/// tutorial regardless of whether it originated at Play or a Steam invite.
fn first_training_route(
    first: AppState,
    destination: AppState,
    onboarding: bool,
) -> (AppState, AppState) {
    if onboarding {
        (
            if first == destination {
                AppState::FirstRunTraining
            } else {
                first
            },
            AppState::FirstRunTraining,
        )
    } else {
        (first, destination)
    }
}

/// Where a launch goes once the chemistry has parsed, and where it was headed.
///
/// Returns `(first screen, eventual destination)`. They differ only while a
/// legal gate is in the way: the destination is what this launch would have
/// reached with no gates at all, and `legal` resumes it once the player is
/// through. Returned together rather than computed in two places so the
/// invariant "the gates never change where a launch ends up" is one assertion.
///
/// Split out of [`finish_loading`] purely so it can be tested: reaching that
/// system otherwise needs the whole asset pipeline.
///
/// The joining check comes *first*, ahead of the "did the command line say
/// anything" one, because a Steam invite can set the launch mode while this
/// is still loading — `steam::handle_lobby_join_requested` deliberately
/// leaves the state alone in that case, since moving it would strand this
/// very system, and this is where that deferred hand-off lands. `--join` and
/// Steam's `+connect_lobby` reach the same branch by the ordinary route.
fn next_state_after_loading(
    from_args: bool,
    mode: crate::net::LaunchMode,
    accepted: bool,
    pre_release: bool,
) -> (AppState, AppState) {
    let destination = if matches!(
        mode,
        crate::net::LaunchMode::Join(_) | crate::net::LaunchMode::JoinSteam(_)
    ) {
        // A guest waits here — see `AppState::Connecting`'s doc comment —
        // instead of running the full simulation against a handshake that has
        // not finished, or may never.
        AppState::Connecting
    } else if from_args {
        AppState::Playing
    } else {
        AppState::MainMenu
    };
    // Legal first: the agreement gates the game itself, so it outranks an
    // informational notice that shows every launch anyway.
    let first = if !accepted {
        AppState::Agreement
    } else if pre_release {
        AppState::PreRelease
    } else {
        destination
    };
    (first, destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{steam::LobbyId, LaunchMode};

    #[test]
    fn loading_keeps_the_first_asset_until_the_other_file_is_ready() {
        let mut app = App::new();
        let mut reagents = Assets::<ReagentList>::default();
        let reagent_handle = reagents.add(ReagentList(Vec::new()));
        let mut reactions = Assets::<ReactionList>::default();
        let reaction_handle = reactions.add(ReactionList(Vec::new()));
        reactions.remove(&reaction_handle);
        app.insert_resource(reagents)
            .insert_resource(reactions)
            .insert_resource(PendingChemData {
                reagents: reagent_handle.clone(),
                reactions: reaction_handle,
            })
            .insert_resource(NextState::<AppState>::default())
            .insert_resource(LaunchMode::Singleplayer)
            .add_systems(Update, finish_loading);
        app.update();
        app.update();
        assert!(app
            .world()
            .resource::<Assets<ReagentList>>()
            .contains(&reagent_handle));
        assert!(!app.world().contains_resource::<ChemDb>());
    }

    /// Every launch shape, for the tests that sweep all of them.
    fn every_launch() -> Vec<(bool, LaunchMode)> {
        let mut all = Vec::new();
        for mode in [
            LaunchMode::Join("127.0.0.1:5327".parse().unwrap()),
            LaunchMode::JoinSteam(LobbyId::from_raw(1)),
            LaunchMode::Singleplayer,
            LaunchMode::HostSteam,
        ] {
            for from_args in [true, false] {
                all.push((from_args, mode));
            }
        }
        all
    }

    #[test]
    fn first_launch_training_follows_legal_gates_for_every_launch_shape() {
        for (from_args, mode) in every_launch() {
            for accepted in [false, true] {
                for pre_release in [false, true] {
                    let (first, destination) =
                        next_state_after_loading(from_args, mode, accepted, pre_release);
                    let expected = if !accepted {
                        AppState::Agreement
                    } else if pre_release {
                        AppState::PreRelease
                    } else {
                        AppState::FirstRunTraining
                    };
                    assert_eq!(
                        first_training_route(first, destination, true),
                        (expected, AppState::FirstRunTraining)
                    );
                    assert_eq!(
                        first_training_route(first, destination, false),
                        (first, destination)
                    );
                }
            }
        }
    }

    #[test]
    fn a_guest_waits_in_connecting_however_they_were_launched() {
        // The Steam case is the one with teeth: an invite accepted during
        // `Loading` sets the mode without touching the state, so this branch
        // is the *only* thing that ever moves that launch onwards. Getting
        // the order wrong sends it to `MainMenu` and the invite evaporates.
        for mode in [
            LaunchMode::Join("127.0.0.1:5327".parse().unwrap()),
            LaunchMode::JoinSteam(LobbyId::from_raw(1)),
        ] {
            for from_args in [true, false] {
                assert_eq!(
                    next_state_after_loading(from_args, mode, true, false).1,
                    AppState::Connecting,
                    "{mode:?} launched from_args={from_args} must wait for the handshake"
                );
            }
        }
    }

    #[test]
    fn nothing_on_the_command_line_still_means_the_menu() {
        assert_eq!(
            next_state_after_loading(false, LaunchMode::Singleplayer, true, false),
            (AppState::MainMenu, AppState::MainMenu)
        );
        // ...and a flag still skips it, which is what keeps two-terminal
        // co-op testing bearable.
        assert_eq!(
            next_state_after_loading(true, LaunchMode::Singleplayer, true, false),
            (AppState::Playing, AppState::Playing)
        );
        assert_eq!(
            next_state_after_loading(true, LaunchMode::HostSteam, true, false),
            (AppState::Playing, AppState::Playing)
        );
    }

    /// The whole point of returning a pair: a gate delays a launch, it never
    /// redirects one. An invite that arrives on a machine which has not agreed
    /// yet must still be dialling once the player is through the screens.
    #[test]
    fn the_destination_never_depends_on_the_gates() {
        for (from_args, mode) in every_launch() {
            let ungated = next_state_after_loading(from_args, mode, true, false).0;
            for accepted in [true, false] {
                for pre_release in [true, false] {
                    assert_eq!(
                        next_state_after_loading(from_args, mode, accepted, pre_release).1,
                        ungated,
                        "{mode:?} from_args={from_args} accepted={accepted} \
                         pre_release={pre_release} changed where the launch ends up"
                    );
                }
            }
        }
    }

    /// Legal outranks the informational notice, on every launch shape.
    #[test]
    fn the_agreement_comes_before_the_pre_release_notice() {
        for (from_args, mode) in every_launch() {
            assert_eq!(
                next_state_after_loading(from_args, mode, false, true).0,
                AppState::Agreement
            );
            assert_eq!(
                next_state_after_loading(from_args, mode, false, false).0,
                AppState::Agreement
            );
            assert_eq!(
                next_state_after_loading(from_args, mode, true, true).0,
                AppState::PreRelease
            );
        }
    }
}
