//! The two screens every launch passes through before the game proper.
//!
//! Two separate obligations that happen to look alike:
//!
//! * The **agreement** gate shows the EULA and privacy policy, once, on the
//!   first launch that has no acceptance on record. Accepting writes a marker
//!   file and it is never shown again.
//! * The **pre-release** notice says the game is unfinished. It shows on every
//!   launch while [`PRE_RELEASE`] is set, and records nothing.
//!
//! Both sit in `AppState` rather than `MenuScreen` because they must gate
//! *every* way into the game, and two of those ways — a `--solo` command line
//! and a Steam invite — never touch the menu at all. `chem_data::
//! next_state_after_loading` is the single chokepoint they hook into; it hands
//! the eventual destination here as [`LaunchDestination`] so the gates can
//! resume a launch they interrupted.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::menu::{choice, menu_panel_shell};
use crate::ui::{TEXT_DIM, WARNING_BG, WARNING_BORDER, plain_markdown};
use crate::AppState;

/// Whether the early-access notice shows on launch.
///
/// A plain constant rather than a cargo feature: flipping it is a one-character
/// diff reviewed like any other change, it cannot desync between `cargo test`
/// and a release build the way a default-on feature can, and it needs no
/// coordination with the existing `packed-assets`/`trenchbroom` feature matrix.
/// Set it to `false` when the game stops being pre-release; the screen and its
/// tests stay in the tree for the next early-access build.
pub const PRE_RELEASE: bool = true;

const EULA: &str = include_str!("../../EULA.md");
const PRIVACY: &str = include_str!("../../PRIVACY.md");

/// Where this launch was headed before the gates intercepted it.
///
/// Remembered rather than re-derived, because after the gate it can no longer
/// be worked out: `LaunchedFromArgs` alone cannot tell `Connecting` from
/// `Playing`, and a Steam invite accepted while a gate is up changes the answer
/// from under it (see `net::steam::handle_lobby_join_requested`).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchDestination(pub AppState);

impl Default for LaunchDestination {
    fn default() -> Self {
        // Only reachable if a gate is entered without the router having run,
        // which no shipping path does. The menu is the safe place to land.
        LaunchDestination(AppState::MainMenu)
    }
}

/// Whether this machine has accepted the agreement.
///
/// Read once at plugin build, before any state runs, so the router can ask
/// without waiting on a file read mid-frame.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct Acceptance(pub bool);

/// Where the marker file is written.
///
/// A resource rather than a direct [`record_path`] call at the point of use so
/// the click tests can redirect it into a temporary directory. Writing into the
/// player's real data root from `cargo test` is the trap `menu`'s own tests
/// carry a comment about.
#[derive(Resource, Debug, Clone)]
struct RecordPath(std::path::PathBuf);

impl Default for RecordPath {
    fn default() -> Self {
        RecordPath(record_path())
    }
}

/// The on-disk record. One flag plus an advisory timestamp, so a support
/// question about when a machine agreed has an answer.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct AgreementRecord {
    accepted: bool,
    /// Seconds since the Unix epoch. Advisory only — nothing reads it back,
    /// and a wrong clock cannot un-accept anything.
    accepted_at: u64,
}

/// Beside `settings.ron` in the data root, deliberately **not** under
/// `saves_root()`: acceptance belongs to this machine's user, and must not ride
/// Steam Cloud to a different install that never saw the screen.
fn record_path() -> std::path::PathBuf {
    crate::saves::data_root().join("legal.ron")
}

/// Reads the marker file. Anything unreadable counts as not accepted.
///
/// Unlike `Settings::load`, falling back here costs the player one extra
/// screen rather than their preferences, and this file is written exactly once
/// and never rewritten, so there is no torn-write window to speak of.
fn load_acceptance() -> Acceptance {
    let path = record_path();
    if !path.exists() {
        return Acceptance(false);
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => match ron::from_str::<AgreementRecord>(&text) {
            Ok(record) => Acceptance(record.accepted),
            Err(error) => {
                warn!("ignoring unreadable {}: {error}", path.display());
                Acceptance(false)
            }
        },
        Err(error) => {
            warn!("could not read {}: {error}", path.display());
            Acceptance(false)
        }
    }
}

/// Writes the marker synchronously, at the click.
///
/// Not routed through `settings::persist_settings`, which only runs in
/// `Playing`/`MainMenu` and would silently drop a write made from a gate.
fn write_acceptance(path: &std::path::Path) {
    let record = AgreementRecord {
        accepted: true,
        accepted_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs())
            .unwrap_or_default(),
    };
    let Ok(text) = ron::ser::to_string_pretty(&record, default()) else {
        return;
    };
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            warn!("could not record the agreement: {error}");
            return;
        }
    }
    if let Err(error) = std::fs::write(path, text) {
        // The player agreed; failing to write it back only costs them the
        // screen again next launch, so this must never be fatal.
        warn!("could not record the agreement: {error}");
    }
}

/// Every state that draws menu-shaped UI.
///
/// Its own function because several `run_if` chains across four modules need
/// the same answer, and the failure mode of missing one is a screen that cannot
/// be clicked, scrolled or focused — silent, and only on a first launch, which
/// is the launch nobody re-tests.
pub fn in_menu_like_state(state: Res<State<AppState>>) -> bool {
    matches!(
        state.get(),
        AppState::Agreement
            | AppState::PreRelease
            | AppState::MainMenu
            | AppState::Lobby
            | AppState::Connecting
    )
}

#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
enum LegalAction {
    Accept,
    Quit,
    Continue,
}

/// Root of whichever gate is up, despawned wholesale on the way out.
#[derive(Component)]
struct LegalRoot;

pub struct LegalPlugin;

impl Plugin for LegalPlugin {
    fn build(&self, app: &mut App) {
        // Read before any state runs, the same way `Settings::load` is at
        // `SettingsPlugin::build`, so the router can ask synchronously.
        let accepted = load_acceptance().0 || bypassed();
        app.insert_resource(Acceptance(accepted))
            .init_resource::<RecordPath>()
            .init_resource::<LaunchDestination>()
            .add_systems(OnEnter(AppState::Agreement), show_agreement)
            .add_systems(OnEnter(AppState::PreRelease), show_pre_release)
            .add_systems(OnExit(AppState::Agreement), clear_screen)
            .add_systems(OnExit(AppState::PreRelease), clear_screen)
            .add_systems(
                Update,
                handle_legal_clicks.run_if(
                    in_state(AppState::Agreement).or_else(in_state(AppState::PreRelease)),
                ),
            );
    }
}

/// Whether an automated run should skip both gates.
///
/// The debug playtest harnesses and the capture tools drive the game by waiting
/// on states; a gate nobody clicks would hang them forever. Shipping builds
/// never take this path.
fn bypassed() -> bool {
    cfg!(debug_assertions)
        && std::env::args().any(|arg| {
            arg.ends_with("-playtest") || arg == "--asset-tour" || arg == "--trailer"
        })
}

/// Whether the pre-release notice should show at all.
pub fn pre_release_enabled() -> bool {
    PRE_RELEASE && !bypassed()
}

fn clear_screen(mut commands: Commands, roots: Query<Entity, With<LegalRoot>>) {
    for root in &roots {
        commands.entity(root).try_despawn();
    }
}

/// Renders a repository Markdown document as menu text.
///
/// Deliberately much smaller than `menu::credits_text`, which it does not
/// share code with: half of that function is `CREDITS.md`-specific pipe-table
/// and section-skipping logic that a prose document has no use for.
fn document_text(source: &str) -> String {
    let mut out = String::new();
    for raw in source.lines() {
        let line = raw.trim();
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        // Table rules and blockquote markers are structure, not prose.
        if line.starts_with("|---") || line.starts_with("---") {
            continue;
        }
        let line = line.trim_start_matches('>').trim();
        if let Some(heading) = line.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&plain_markdown(heading).to_uppercase());
            out.push_str("\n\n");
            continue;
        }
        if line.starts_with('|') {
            let cells: Vec<_> = line
                .trim_matches('|')
                .split('|')
                .map(|cell| plain_markdown(cell.trim()))
                .collect();
            out.push_str(&cells.join("  -  "));
            out.push('\n');
            continue;
        }
        out.push_str(&plain_markdown(line));
        out.push('\n');
    }
    crate::ui::font_safe_text(out)
}

fn show_agreement(mut commands: Commands) {
    menu_panel_shell(
        &mut commands,
        LegalRoot,
        "Before you play",
        "Please read the agreement and privacy policy. Scroll with the wheel, Page Up/Down, or controller bumpers/right stick.",
        |panel| {
            panel
                .spawn((
                    Node {
                        width: percent(100),
                        max_height: vh(60),
                        padding: UiRect::right(px(12)),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    crate::ui::ScrollPane,
                ))
                .with_children(|body| {
                    body.spawn((
                        // One pane holding both documents, because one Accept
                        // covers both and splitting them would imply otherwise.
                        Text::new(format!(
                            "{}\n\n{}",
                            document_text(EULA),
                            document_text(PRIVACY)
                        )),
                        TextFont::from_font_size(13.0),
                        TextColor(TEXT_DIM),
                        TextLayout {
                            linebreak: LineBreak::WordBoundary,
                            ..default()
                        },
                        Node {
                            width: percent(100),
                            ..default()
                        },
                    ));
                });
            // Accept first so it takes default focus. There is deliberately no
            // Back or Decline here: the game cannot run without agreement, so
            // the only way past is Accept, and the only way out is Quit.
            // Escape therefore does nothing on this screen, by design.
            panel.spawn(choice(
                "Accept and continue",
                "You agree to the terms above.",
                LegalAction::Accept,
            ));
            panel.spawn(choice(
                "Quit",
                "Close ChemGame without agreeing.",
                LegalAction::Quit,
            ));
        },
    );
}

fn show_pre_release(mut commands: Commands) {
    menu_panel_shell(
        &mut commands,
        LegalRoot,
        "Pre-release build",
        "ChemGame is unfinished software. Literally everything is subject to change.",
        |panel| {
            panel
                .spawn((
                    Node {
                        width: percent(100),
                        padding: UiRect::all(px(14)),
                        margin: UiRect::vertical(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(8),
                        ..default()
                    },
                    BackgroundColor(WARNING_BG),
                    BorderColor::all(WARNING_BORDER),
                ))
                .with_children(|callout| {
                    for line in [
                        "This is a test build. Expect bugs, rough edges, and unfinished features.",
                        "Saved games may stop loading after an update, and progress can be lost.",
                        "Multiplayer sessions are hosted by players. Voice chat is push-to-talk and is never recorded.",
                        "Please report anything broken - that is what this build is for.",
                    ] {
                        callout.spawn(crate::ui::label(line, 14.0, TEXT_DIM));
                    }
                });
            panel.spawn(choice(
                "Continue",
                "Go to the main menu.",
                LegalAction::Continue,
            ));
        },
    );
}

fn handle_legal_clicks(
    buttons: Query<(Entity, &Interaction, &LegalAction)>,
    activation: crate::menu::ControlActivation,
    mut acceptance: ResMut<Acceptance>,
    path: Res<RecordPath>,
    destination: Res<LaunchDestination>,
    mut next: ResMut<NextState<AppState>>,
    mut quit: MessageWriter<AppExit>,
) {
    for (entity, interaction, action) in &buttons {
        // `Interaction::Pressed` alone is not a click: a button under a held
        // mouse button stays pressed across frames, and `menu::navigate_menu`
        // writes the same value to synthesise a controller activation. Asking
        // `ControlActivation` for the actual edge is what every other handler
        // in the project does, and skipping it here accepted the agreement
        // with no click at all.
        if *interaction != Interaction::Pressed || !activation.accepts(entity) {
            continue;
        }
        match action {
            LegalAction::Accept => {
                write_acceptance(&path.0);
                acceptance.0 = true;
                next.set(if pre_release_enabled() {
                    AppState::PreRelease
                } else {
                    destination.0
                });
            }
            LegalAction::Continue => next.set(destination.0),
            LegalAction::Quit => {
                quit.write(AppExit::Success);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A career save syncs through Steam Cloud; a legal acknowledgement must
    /// not, or a second machine would silently inherit an agreement nobody saw
    /// on it. Mirrors `settings::settings_live_outside_the_cloud_save_directory`.
    #[test]
    fn the_record_lives_outside_the_cloud_save_directory() {
        let path = record_path();
        assert_eq!(path, crate::saves::data_root().join("legal.ron"));
        assert!(!path.starts_with(crate::saves::saves_root()));
    }

    /// Exercised through the decode path rather than `load_acceptance`, which
    /// reads a fixed path that concurrent tests must not fight over.
    #[test]
    fn a_corrupt_record_re_prompts_rather_than_panicking() {
        for text in ["{{{", "", "(accepted: \"yes\")"] {
            assert!(ron::from_str::<AgreementRecord>(text).is_err());
        }
        // A well-formed record with nothing set is "not accepted", not a panic.
        let empty: AgreementRecord = ron::from_str("()").expect("unit record parses");
        assert!(!empty.accepted);
    }

    #[test]
    fn a_record_round_trips() {
        let record = AgreementRecord {
            accepted: true,
            accepted_at: 1_726_500_000,
        };
        let text = ron::ser::to_string_pretty(&record, default()).expect("serializes");
        assert_eq!(ron::from_str::<AgreementRecord>(&text).unwrap(), record);
    }

    /// The bundled font has a compact glyph set, and `font_safe_text`'s
    /// transliteration table is finite: a section sign or a non-breaking space
    /// pasted into a legal document would render as a missing-glyph box. This
    /// turns that from a shipped visual bug into a test failure.
    #[test]
    fn both_documents_render_without_missing_glyphs() {
        for (name, source) in [("EULA.md", EULA), ("PRIVACY.md", PRIVACY)] {
            let rendered = document_text(source);
            assert!(!rendered.trim().is_empty(), "{name} rendered empty");
            assert_eq!(
                crate::ui::font_safe_text(&rendered),
                rendered,
                "{name} still contains characters the font cannot show"
            );
            let offenders: Vec<char> = rendered.chars().filter(|c| !c.is_ascii()).collect();
            assert!(
                offenders.is_empty(),
                "{name} must be ASCII-only; found {offenders:?}"
            );
        }
    }

    /// The gates alone, with no window and no Steam.
    ///
    /// The record path is redirected into this process's temp directory: a test
    /// must never write into the player's real data root, which is the same
    /// rule `menu`'s save-screen tests follow.
    fn gate_app(state: AppState, destination: AppState) -> App {
        let scratch = std::env::temp_dir().join(format!(
            "chemgame-legal-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin)
            .init_state::<AppState>()
            .insert_resource(Acceptance(false))
            .insert_resource(RecordPath(scratch.join("legal.ron")))
            .insert_resource(LaunchDestination(destination))
            .add_message::<AppExit>()
            .add_systems(
                Update,
                handle_legal_clicks.run_if(
                    in_state(AppState::Agreement).or_else(in_state(AppState::PreRelease)),
                ),
            );
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(state);
        app.update();
        app
    }

    fn state(app: &App) -> AppState {
        *app.world().resource::<State<AppState>>().get()
    }

    /// Twice, because `StateTransition` runs before `Update`: a state set while
    /// handling the click is not current until the following frame. Mirrors
    /// `menu::tests::click`.
    fn click(app: &mut App, action: LegalAction) {
        app.world_mut().spawn((Interaction::Pressed, action));
        // No `ButtonInput<MouseButton>` resource exists in this harness, which
        // `ControlActivation` reads as "not mouse-driven" and allows - the same
        // way `menu`'s own click tests work.
        app.update();
        app.update();
    }

    /// The gate must survive frames in which nothing happens.
    ///
    /// Stands in for the launch itself, which cannot be driven from a test:
    /// `SteamAPI_RestartAppIfNecessary` relaunches the process through Steam,
    /// so a spawned run exits before it reaches a gate. What that run would
    /// have checked is exactly this — the screen comes up and stays up until
    /// somebody activates a control.
    #[test]
    fn the_gate_holds_until_a_control_is_actually_activated() {
        let mut app = gate_app(AppState::Agreement, AppState::MainMenu);
        // A button exists and is focused, the way `prepare_menu_navigation`
        // leaves it on entering any screen. Nothing presses it.
        app.world_mut()
            .spawn((Interaction::None, LegalAction::Accept));
        app.world_mut()
            .insert_resource(ButtonInput::<MouseButton>::default());
        for _ in 0..10 {
            app.update();
        }

        assert_eq!(state(&app), AppState::Agreement, "the gate must stay up");
        assert!(
            !app.world().resource::<Acceptance>().0,
            "nothing may be accepted without an activation"
        );
        assert!(
            !app.world().resource::<RecordPath>().0.exists(),
            "no marker file may be written without an activation"
        );
    }

    /// The bug this guard exists for: a button left sitting in
    /// `Interaction::Pressed` by a held mouse button, or by the synthetic press
    /// `menu::navigate_menu` writes to move focus, is not a click. Without
    /// `ControlActivation` the agreement accepted itself on the first frame,
    /// before anybody saw it.
    #[test]
    fn a_pressed_button_is_not_a_click_without_a_real_activation() {
        let mut app = gate_app(AppState::Agreement, AppState::MainMenu);
        // A real mouse is present and its button is *not* down this frame.
        app.world_mut()
            .insert_resource(ButtonInput::<MouseButton>::default());
        app.world_mut()
            .spawn((Interaction::Pressed, LegalAction::Accept));
        app.update();
        app.update();

        assert_eq!(
            state(&app),
            AppState::Agreement,
            "a stale pressed state must not accept the agreement"
        );
        assert!(!app.world().resource::<Acceptance>().0);
    }

    #[test]
    fn accepting_lands_on_the_remembered_destination() {
        // `PRE_RELEASE` is on, so Accept stops at the notice first; the
        // destination is what it resumes to afterwards.
        for destination in [AppState::MainMenu, AppState::Connecting, AppState::Playing] {
            let mut app = gate_app(AppState::Agreement, destination);
            click(&mut app, LegalAction::Accept);

            assert!(
                app.world().resource::<Acceptance>().0,
                "accepting must be recorded in the resource"
            );
            // ...and on disk, or the screen returns on the next launch.
            let path = app.world().resource::<RecordPath>().0.clone();
            let written = std::fs::read_to_string(&path).expect("the marker must be written");
            assert!(
                ron::from_str::<AgreementRecord>(&written)
                    .expect("the marker must parse")
                    .accepted
            );
            assert_eq!(
                state(&app),
                if pre_release_enabled() {
                    AppState::PreRelease
                } else {
                    destination
                }
            );
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn continuing_past_the_notice_lands_on_the_remembered_destination() {
        for destination in [AppState::MainMenu, AppState::Connecting, AppState::Playing] {
            let mut app = gate_app(AppState::PreRelease, destination);
            click(&mut app, LegalAction::Continue);
            assert_eq!(state(&app), destination);
        }
    }

    #[test]
    fn quitting_the_agreement_exits_rather_than_advancing() {
        let mut app = gate_app(AppState::Agreement, AppState::MainMenu);
        click(&mut app, LegalAction::Quit);

        assert_eq!(
            state(&app),
            AppState::Agreement,
            "declining must not let the launch through"
        );
        assert!(!app.world().resource::<Acceptance>().0);
        let exits = app.world().resource::<Messages<AppExit>>();
        assert!(!exits.is_empty(), "Quit must ask the app to close");
    }

    /// Markdown structure should not survive into the rendered prose.
    #[test]
    fn markdown_structure_is_stripped() {
        let rendered = document_text("## A heading\n\nSome **bold** text.\n\n> A note.\n");
        assert!(rendered.contains("A HEADING"));
        assert!(!rendered.contains('#'));
        assert!(!rendered.contains('*'));
        assert!(rendered.contains("A note."));
    }
}
