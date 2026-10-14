//! Steam Networking Sockets transport + lobby matchmaking.
//!
//! Sits *alongside* the direct/LAN transport in `net/mod.rs` rather than
//! replacing it: `--host`/`--join <addr>` (and the existing in-memory test
//! harness) keep using the original `renet`/netcode path untouched. This
//! module is `renet2` + Steam only, reached through
//! `LaunchMode::HostSteam`/`JoinSteam`.
//!
//! Two transports coexist because they solve different problems for
//! different audiences: the direct path is what makes two-terminal LAN
//! testing possible without Steam running at all, and Steam is what a real
//! player actually uses — no address to type, no port to forward, no NAT
//! problem, because Valve's relay network (SDR) handles all of that behind
//! `SteamServerTransport`/`SteamClientTransport`.
//!
//! `bevy_replicon_renet2` is a locally-patched crate — see
//! `crates/bevy_replicon_renet2_patched/PATCH_NOTES.md` for why.
//!
//! # The join flow
//!
//! There is no join code. A friend either accepts a Steam overlay invite —
//! [`handle_lobby_join_requested`] reacts to Steamworks'
//! `GameLobbyJoinRequested` callback from the menu or the loading screen
//! alike, which is the standard Steam convention — or (future work, not
//! built yet) picks a friend from an in-app lobby list. Both hand back a
//! [`LobbyId`], never a `SteamId` or address directly, which is why
//! [`LaunchMode::JoinSteam`] carries a lobby: the host's `SteamId` is looked
//! up from it once joined.
//!
//! The one invite that is refused rather than served is one accepted
//! *mid-game*: this project has no teardown for a running lab, so joining
//! from inside one would stack a second lab on the first — see
//! [`handle_lobby_join_requested`] for the full reasoning. Steam only fires
//! that callback when the process is already running, though; when it is
//! not, Steam relaunches the executable with `+connect_lobby <id>` and fires
//! nothing at all, which is why `LaunchMode::from_args` parses that argument
//! too. Both halves have to exist or accepting an invite works only some of
//! the time, depending on something the player never thinks about.
//!
//! # Async callbacks vs. the ECS
//!
//! `Matchmaking::create_lobby`/`join_lobby` hand back their result through a
//! `FnOnce` callback that Steam invokes while pumping its own callback queue
//! (`bevy_steamworks`'s `run_steam_callbacks`, in `First`) — not as a Bevy
//! system, so it cannot touch `Commands` directly. Each bridges back to a
//! system via a plain [`std::sync::mpsc`] channel stashed in a resource:
//! the callback sends once and is done, a polling system in `Update` drains
//! it the next time it runs.

use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

use bevy::ecs::system::Local;

use bevy::prelude::*;
use bevy_renet2::steam::{
    AccessPermission, SteamClientTransport, SteamServerConfig, SteamServerTransport,
};
use bevy_replicon::prelude::{ClientState, RepliconChannels};
use bevy_replicon_renet2::renet2::{ConnectionConfig, DisconnectReason, RenetClient, RenetServer};
use bevy_replicon_renet2::{RenetChannelsExt, RepliconRenetPlugins};
use bevy_steamworks::{CallbackResult, SResult, SteamId, SteamworksEvent};
pub use bevy_steamworks::{Client, LobbyId};

use super::{hosting_steam, joining_steam, lobby, ConnectFailed};
use crate::AppState;

/// Valve's App ID for this game, from the Steamworks partner dashboard.
///
/// `steamworks::Client::init_app` also accepts this via `steam_appid.txt`
/// next to the executable (the dev-only path — see `.gitignore`), but a
/// named constant is what the rest of this module and `main.rs` build
/// against, so both routes agree on the same number.
pub const STEAM_APP_ID: u32 = 5_103_230;

/// Four chemists total: one host and at most three remote clients.
///
/// Steam's lobby count includes its owner; the transport's client count does
/// not. Keeping both names prevents an off-by-one fifth chemist.
pub const LOBBY_CAPACITY: usize = 4;
pub(super) const MAX_REMOTE_CLIENTS: usize = super::MAX_REMOTE_CLIENTS;
const _: () = assert!(MAX_REMOTE_CLIENTS + 1 == LOBBY_CAPACITY);
const PROTOCOL_LOBBY_KEY: &str = "chem_protocol";

/// The lobby currently being hosted, once Steam has actually created it.
///
/// Read by the pre-game lobby screen (which needs somewhere to send an
/// invite, a member list to draw, and room data to write) and by
/// [`serve_existing_lobby`], which turns an already-open lobby into a served
/// lab rather than creating a second one.
#[derive(Resource, Clone, Copy, Debug)]
pub struct HostedLobby(pub LobbyId);

/// Bridges [`create_lobby`](bevy_steamworks::Matchmaking::create_lobby)'s
/// callback back into a system; see the module doc.
///
/// `Receiver` alone is `Send` but not `Sync` (it assumes one consumer), and
/// a `Resource` needs both — the `Mutex` costs nothing real here since only
/// this module's own polling system ever touches it, one call at a time.
#[derive(Resource)]
struct PendingLobbyCreation(Mutex<Receiver<SResult<LobbyId>>>);

/// Bridges [`join_lobby`](bevy_steamworks::Matchmaking::join_lobby)'s
/// callback back into a system; see the module doc.
#[derive(Resource)]
struct PendingLobbyJoin(Mutex<Receiver<Result<LobbyId, ()>>>);

/// The lobby this process has actually joined as a guest.
///
/// Exists so [`abandon_join`] can leave it again. Dropping the transport
/// closes the P2P connection but says nothing to matchmaking, so without
/// this a cancelled join leaves the player counted as a lobby member —
/// permanently eating one of the host's four seats, and advertising them to
/// friends as being in a lab they walked out of.
#[derive(Resource, Clone, Copy, Debug)]
pub struct JoinedLobby(pub LobbyId);

/// How many times to dial the host before giving up.
///
/// More than one because of a race with no race-free alternative: the host
/// gates connections on `AccessPermission::InLobby`, which `renet2_steam`
/// checks against `lobby_members` — the host's *locally propagated* view of
/// who is in the lobby. This process calls `connect_p2p` the instant its own
/// `join_lobby` callback returns, which can be before the host's copy of the
/// member list has caught up, and the host then rejects outright and
/// silently (`renet2_steam`'s reject arm logs nothing). Without a retry that
/// reads to the player as "could not reach the host" about a host who is
/// sitting right there hosting — this module's original bug in a new
/// costume.
const JOIN_ATTEMPTS: u8 = 5;

/// Long enough for a lobby membership change to propagate, short enough that
/// five of them still fit inside the patience of someone watching a
/// Connecting screen.
const JOIN_RETRY_DELAY: Duration = Duration::from_millis(500);

/// How quickly a dial has to fail to count as a *refusal* worth retrying.
///
/// A rejected connection comes back in well under a second — the host
/// answers immediately, it just says no. A host who is not there at all
/// instead runs out Steam's own ~10s connect timeout. Retrying that five
/// times would leave someone staring at the Connecting screen for the better
/// part of a minute before being told the obvious, so anything slower than
/// this is reported straight away.
const REFUSAL_WINDOW: Duration = Duration::from_secs(3);

/// A join in flight, kept so a rejected dial can be tried again rather than
/// reported as a dead host. See [`JOIN_ATTEMPTS`].
#[derive(Resource, Debug)]
struct SteamJoinAttempt {
    lobby: LobbyId,
    host: SteamId,
    /// Dials remaining *after* the one currently in flight.
    attempts_left: u8,
    /// When the outstanding dial was opened, so a refusal can be told from a
    /// timeout — see [`REFUSAL_WINDOW`].
    dialed_at: Duration,
    /// When [`retry_steam_join`] should dial again; `None` while a dial is
    /// still outstanding.
    retry_at: Option<Duration>,
}

pub struct SteamPlugin;

/// This guest joined a lobby whose save has no look for them, so the menu
/// shows the character creator before the crew screen.
#[derive(Resource)]
pub struct NeedsLook;

impl Plugin for SteamPlugin {
    fn build(&self, app: &mut App) {
        // The renet2 backend itself. Nothing below works without it, and its
        // absence is exactly the bug this module shipped with: `RepliconRenet
        // ServerPlugin` is what installs `bevy_renet2::steam::SteamServer
        // Plugin`, and *that* is the only thing that ever calls
        // `SteamServerTransport::update()` — the only place the listen socket
        // is drained and an incoming connection is `accept()`ed. Without it a
        // host opened a lobby, printed "lab open", and then ignored every
        // knock at the door in complete silence. The client half is just as
        // total: `SteamClientPlugin` is what calls `SteamClientTransport::
        // update()`, which is what calls `RenetClient::set_connected()`, which
        // is what moves replicon's `ClientState` — so `net::finish_joining`
        // and `report_join_failure_steam` below both sat waiting on a
        // transition that could never happen. No connection, and no error
        // either: the guest hung on the Connecting screen forever.
        //
        // Added here rather than beside the direct/LAN group in `NetPlugin`
        // for three reasons. `main.rs` only adds `SteamPlugin` once Steam
        // actually initialised, and these plugins are dead weight otherwise.
        // Every resource they drive (`RenetServer`, `SteamServerTransport`,
        // `RenetClient`, `SteamClientTransport`) is created in this file.
        // And the group's name collides with `bevy_replicon_renet`'s
        // identically-named one — two of those a line apart in `net/mod.rs`
        // is the exact shape of confusion that lost this plugin in the first
        // place. Ordering against `RepliconPlugins` does not matter; the sets
        // it configures need not already exist.
        app.add_plugins(RepliconRenetPlugins)
            // Only ever added by `main.rs` after `SteamworksPlugin` itself
            // initialised successfully, so `SteamworksEvent` is guaranteed
            // registered by the time these systems run — see main.rs.
            .add_systems(Startup, prewarm_relay_network)
            .add_systems(
                OnEnter(AppState::Playing),
                start_hosting_steam.run_if(hosting_steam),
            )
            // Retried each frame rather than once on enter: `--host-steam`
            // reaches `Playing` before `create_lobby`'s callback returns, so
            // there is no lobby to serve yet on the first frame.
            .add_systems(
                Update,
                serve_existing_lobby
                    .run_if(in_state(AppState::Playing))
                    .run_if(hosting_steam)
                    .run_if(resource_exists::<HostedLobby>),
            )
            .add_systems(
                Update,
                publish_looks
                    .run_if(in_state(AppState::Playing))
                    .run_if(resource_exists::<HostedLobby>)
                    .run_if(resource_changed::<crate::player::PlayerLooks>),
            )
            // The pre-game crew screen. Ordered: carry out the click, re-read
            // Steam, then act on what it says — so a ready flag set this frame
            // is visible to the countdown in the same frame.
            .add_systems(
                Update,
                (
                    apply_lobby_intent,
                    poll_lobby_view,
                    drive_host_countdown
                        .run_if(resource_exists::<HostedLobby>)
                        .run_if(resource_exists::<lobby::LobbyView>)
                        .run_if(resource_exists::<lobby::LobbySettings>),
                    (
                        // Held while a guest builds their look; they follow
                        // the host in as soon as they are done.
                        follow_host_launch.run_if(not(in_state(
                            crate::menu::MenuScreen::CharacterCreator,
                        ))),
                        notice_host_left,
                    )
                        .run_if(resource_exists::<JoinedLobby>)
                        .run_if(resource_exists::<lobby::LobbyView>),
                )
                    .chain()
                    .run_if(in_state(AppState::Lobby)),
            )
            // A joining process stops at `AppState::Connecting` — see its doc
            // comment on `AppState` — instead of running the full simulation
            // against a lobby that may never answer.
            .add_systems(
                OnEnter(AppState::Connecting),
                start_joining_steam.run_if(joining_steam),
            )
            .add_systems(
                OnEnter(ClientState::Disconnected),
                report_join_failure_steam
                    .run_if(in_state(AppState::Connecting).and_then(joining_steam)),
            )
            // The handshake landed, so the retry bookkeeping below has nothing
            // left to watch for.
            .add_systems(
                OnEnter(ClientState::Connected),
                forget_join_attempt.run_if(joining_steam),
            )
            .add_systems(
                Update,
                (
                    // Not gated to any state or launch mode: an overlay invite
                    // can be accepted from the menu or while loading, which is
                    // exactly when this callback actually fires. The one case
                    // it refuses is mid-game — see the system itself.
                    handle_lobby_join_requested,
                    poll_lobby_creation.run_if(resource_exists::<PendingLobbyCreation>),
                    poll_lobby_join.run_if(resource_exists::<PendingLobbyJoin>),
                    retry_steam_join.run_if(resource_exists::<SteamJoinAttempt>),
                ),
            );
    }
}

/// The Steam client's handshake failed or timed out — the Steam-typed
/// counterpart of `net::report_join_failure`. Kept separate because the
/// Steam transport's `RenetClient` (`bevy_replicon_renet2::renet2::
/// RenetClient`) is a different type from the LAN transport's, despite the
/// shared name, and each is gated so only one ever fires off the one shared
/// `ClientState` transition.
///
/// Retries first, though: see [`JOIN_ATTEMPTS`] for the race that makes a
/// single refused dial say nothing about whether the host is actually there.
fn report_join_failure_steam(
    mut commands: Commands,
    client: Option<Res<RenetClient>>,
    time: Res<Time<Real>>,
    attempt: Option<ResMut<SteamJoinAttempt>>,
    mut failed: MessageWriter<ConnectFailed>,
) {
    if let Some(mut attempt) = attempt {
        let refused = time.elapsed().saturating_sub(attempt.dialed_at) < REFUSAL_WINDOW;
        if refused && attempt.attempts_left > 0 {
            attempt.attempts_left -= 1;
            attempt.retry_at = Some(time.elapsed() + JOIN_RETRY_DELAY);
            // Both must go, not just be overwritten later: `resource_added::
            // <RenetClient>` is what puts `ClientState` back into
            // `Connecting`, and inserting over a live resource counts as
            // *changed*, not *added* — so a redial on top of the old client
            // would never re-arm this system for the attempt after it.
            commands.remove_resource::<RenetClient>();
            commands.remove_resource::<SteamClientTransport>();
            warn!(
                "the host refused or dropped the connection; retrying ({} left)",
                attempt.attempts_left + 1
            );
            return;
        }
        commands.remove_resource::<SteamJoinAttempt>();
    }

    let reason = match client.and_then(|client| client.disconnect_reason()) {
        Some(DisconnectReason::Transport) | None => {
            "could not reach the host over Steam — check that they're still hosting".to_string()
        }
        Some(reason) => reason.to_string(),
    };
    failed.write(ConnectFailed { reason });
}

/// Dials the host again once the delay [`report_join_failure_steam`] set has
/// elapsed.
///
/// Redialling from a later frame rather than inside the failure handler is
/// deliberate: the removals above are queued commands, so a same-frame
/// re-insert would land in the same flush and `resource_added` would never
/// see the gap.
fn retry_steam_join(
    mut commands: Commands,
    client: Res<Client>,
    channels: Res<RepliconChannels>,
    time: Res<Time<Real>>,
    existing: Option<Res<RenetClient>>,
    mut attempt: ResMut<SteamJoinAttempt>,
    mut failed: MessageWriter<ConnectFailed>,
) {
    if existing.is_some() {
        return;
    }
    let Some(retry_at) = attempt.retry_at else {
        return;
    };
    if time.elapsed() < retry_at {
        return;
    }
    attempt.retry_at = None;
    attempt.dialed_at = time.elapsed();
    dial_host(
        &mut commands,
        &client,
        &channels,
        attempt.lobby,
        attempt.host,
        &mut failed,
    );
}

/// The handshake finished, so there is nothing left to retry.
fn forget_join_attempt(mut commands: Commands) {
    commands.remove_resource::<SteamJoinAttempt>();
}

/// Closes a Steam-hosted lab down on the way out to the menu.
///
/// The lobby has to go with the transport, or the host shows as still hosting
/// in the Steam overlay and friends can accept an invite into a lab that no
/// longer exists.
pub(crate) fn close_host(commands: &mut Commands) {
    commands.remove_resource::<RenetServer>();
    commands.remove_resource::<SteamServerTransport>();
    // Queued for the same reason `abandon_join` queues its own leave:
    // `Commands` has no world access, and leaving needs the `Client`.
    commands.queue(|world: &mut World| {
        let Some(HostedLobby(lobby)) = world.remove_resource::<HostedLobby>() else {
            return;
        };
        if let Some(client) = world.get_resource::<Client>() {
            client.matchmaking().leave_lobby(lobby);
        }
    });
}

/// Drops whatever half-open Steam connection resources exist, for a
/// cancelled or failed join attempt.
pub(crate) fn abandon_join(commands: &mut Commands) {
    commands.remove_resource::<RenetClient>();
    commands.remove_resource::<SteamClientTransport>();
    commands.remove_resource::<PendingLobbyJoin>();
    commands.remove_resource::<SteamJoinAttempt>();
    // Queued rather than done inline because `Commands` has no world access,
    // and the lobby is only known if the join got far enough to enter one.
    // See [`JoinedLobby`] for what leaving actually costs to skip.
    commands.queue(|world: &mut World| {
        let Some(JoinedLobby(lobby)) = world.remove_resource::<JoinedLobby>() else {
            return;
        };
        if let Some(client) = world.get_resource::<Client>() {
            client.matchmaking().leave_lobby(lobby);
            info!("left Steam lobby {lobby:?}");
        }
    });
}

/// Asks Steam to fetch the relay map and start pinging relays now, rather
/// than lazily on the first `connect_p2p`/`create_listen_socket_p2p`.
///
/// Valve's own recommendation, and it matters here more than most: the only
/// P2P connection a player ever opens is the first one, so paying several
/// seconds of relay discovery *inside* the Connecting screen is
/// indistinguishable from the silent hang this module's plugin wiring
/// already caused once.
fn prewarm_relay_network(client: Res<Client>) {
    client.networking_utils().init_relay_network_access();
}

/// Opens a lobby for the pre-game crew screen, at the chosen visibility.
///
/// Split out of the old `start_hosting_steam`, which both created the lobby
/// *and* built the transport in one breath. Those are now two moments: a lobby
/// exists while the host is still gathering people in `AppState::Lobby`, and
/// [`serve_existing_lobby`] turns it into a served lab on the way into
/// `Playing`. `create_lobby` still asks for [`LOBBY_CAPACITY`] regardless of
/// the host's chosen cap — a narrower cap is our own `open_slots` key, because
/// steamworks exposes no setter for Steam's member limit.
fn create_pregame_lobby(commands: &mut Commands, client: &Client, visibility: lobby::Visibility) {
    let (tx, rx) = std::sync::mpsc::channel();
    client.matchmaking().create_lobby(
        visibility.lobby_type(),
        LOBBY_CAPACITY as u32,
        move |result| {
            // The receiver may already be gone if the app is shutting down;
            // nothing to do about that but drop the result.
            let _ = tx.send(result);
        },
    );
    commands.insert_resource(PendingLobbyCreation(Mutex::new(rx)));
    info!("opening a Steam lobby ({visibility:?})...");
}

/// Hosting from the command line, where there is no lobby screen to pass
/// through.
///
/// `--host-steam` exists for testing and skips the menu entirely, so it has
/// nobody to gather and no visibility to choose; it opens a friends-only lobby
/// and [`serve_existing_lobby`] picks it up the moment the lobby lands. A host
/// who came through the menu already has a lobby by now, so this does nothing.
fn start_hosting_steam(
    client: Res<Client>,
    mut commands: Commands,
    hosted: Option<Res<HostedLobby>>,
    pending: Option<Res<PendingLobbyCreation>>,
) {
    if hosted.is_some() || pending.is_some() {
        return;
    }
    create_pregame_lobby(&mut commands, &client, lobby::Visibility::Friends);
}

/// Publishes the lobby's data once Steam has actually created it.
///
/// Only matchmaking state here — no transport. The compatibility fingerprint
/// has to be published before anyone can join (`poll_lobby_join` refuses a
/// lobby without it), and `open_slots`/`state` are what the crew screen and a
/// joining guest read.
fn poll_lobby_creation(
    mut commands: Commands,
    pending: Res<PendingLobbyCreation>,
    client: Res<Client>,
    slot: Option<Res<crate::saves::SaveSlot>>,
) {
    let Ok(result) = pending.0.lock().unwrap().try_recv() else {
        return;
    };
    commands.remove_resource::<PendingLobbyCreation>();

    let lobby = match result {
        Ok(lobby) => lobby,
        Err(e) => {
            error!("could not create a Steam lobby: {e:?}");
            return;
        }
    };

    let protocol = format!("{:016x}", super::PROTOCOL_ID);
    if !client
        .matchmaking()
        .set_lobby_data(lobby, PROTOCOL_LOBBY_KEY, &protocol)
    {
        error!("could not publish the chemistry protocol for Steam lobby {lobby:?}");
        client.matchmaking().leave_lobby(lobby);
        return;
    }
    let matchmaking = client.matchmaking();
    matchmaking.set_lobby_data(lobby, lobby::OPEN_SLOTS_KEY, &LOBBY_CAPACITY.to_string());
    matchmaking.set_lobby_data(lobby, lobby::STATE_KEY, lobby::STATE_LOBBY);
    // Read from disk: the save is not loaded until the lab opens, after
    // which `publish_looks` keeps the key current.
    let looks = slot
        .map(|slot| crate::world_state::saved_looks(&slot))
        .unwrap_or_default();
    matchmaking.set_lobby_data(lobby, lobby::LOOKS_KEY, &looks_value(looks.keys()));
    commands.insert_resource(HostedLobby(lobby));
    commands.init_resource::<lobby::LobbySettings>();
    info!("Steam lobby {lobby:?} open — invite a friend");
}

/// The `looks` key's value: every account's hex id, run together.
///
/// ponytail: one value holds about 248 ids under Steam's 8 KB cap; hash them
/// if a save ever remembers more chemists than that.
fn looks_value<'a>(accounts: impl Iterator<Item = &'a super::AccountId>) -> String {
    accounts.map(ToString::to_string).collect()
}

/// Keeps the `looks` key in step with the live save, so a guest who built a
/// look this session is not asked for another on rejoining.
fn publish_looks(
    client: Res<Client>,
    hosted: Res<HostedLobby>,
    looks: Res<crate::player::PlayerLooks>,
) {
    client.matchmaking().set_lobby_data(
        hosted.0,
        lobby::LOOKS_KEY,
        &looks_value(looks.0.keys()),
    );
}

/// Turns the already-open lobby into a served lab.
///
/// The second half of what `poll_lobby_creation` used to do in one go. Runs on
/// `OnEnter(AppState::Playing)` for a Steam host, whether they came through the
/// crew screen or straight from `--host-steam`, and is what adds the transport
/// rather than creating a second lobby. Retried each frame until the lobby
/// exists, because `--host-steam` reaches `Playing` before `create_lobby`'s
/// callback has come back.
fn serve_existing_lobby(
    mut commands: Commands,
    client: Res<Client>,
    channels: Res<RepliconChannels>,
    hosted: Res<HostedLobby>,
    server: Option<Res<RenetServer>>,
) {
    if server.is_some() {
        return;
    }
    let lobby = hosted.0;
    let server = RenetServer::new(ConnectionConfig::from_channels(
        channels.server_configs(),
        channels.client_configs(),
    ));
    let config = SteamServerConfig {
        max_clients: MAX_REMOTE_CLIENTS,
        // Only players who are in the lobby can open a connection, so an
        // invite is what actually gates who can join — nobody can dial in
        // from outside it.
        access_permission: AccessPermission::InLobby(lobby),
    };
    match SteamServerTransport::new(&client, config) {
        Ok(transport) => {
            // The lab is open now, so a guest who was waiting in the crew
            // screen knows to dial, and `poll_lobby_join` lets late joiners in.
            client
                .matchmaking()
                .set_lobby_data(lobby, lobby::STATE_KEY, lobby::STATE_PLAYING);
            commands.insert_resource(server);
            commands.insert_resource(transport);
            info!("lab open — serving Steam lobby {lobby:?}");
        }
        Err(e) => error!("could not start the Steam transport: {e:?}"),
    }
}

/// Carries out whatever the player pressed on the crew screen.
///
/// The half of the split that holds `Res<Client>`; `menu::handle_menu_clicks`
/// only records the intent. Every Steam call the lobby makes is here, which is
/// why the menu stays testable with no Steam in the world.
#[allow(clippy::too_many_arguments)]
fn apply_lobby_intent(
    mut commands: Commands,
    client: Res<Client>,
    time: Res<Time<Real>>,
    mut intent: ResMut<lobby::LobbyIntent>,
    mut settings: Option<ResMut<lobby::LobbySettings>>,
    view: Option<Res<lobby::LobbyView>>,
    hosted: Option<Res<HostedLobby>>,
    joined: Option<Res<JoinedLobby>>,
) {
    let Some(command) = intent.0.take() else {
        return;
    };
    // Whichever lobby this process is in: a host's own, or one it joined.
    let i_am_host = hosted.is_some();
    let lobby = hosted.map(|hosted| hosted.0).or(joined.map(|j| j.0));
    let matchmaking = client.matchmaking();

    match command {
        lobby::LobbyCommand::Create(visibility) => {
            if lobby.is_none() {
                create_pregame_lobby(&mut commands, &client, visibility);
            }
        }
        lobby::LobbyCommand::ToggleReady => {
            let Some(lobby) = lobby else { return };
            // Per-member data, so a guest writes their own flag without
            // needing to be the owner. The host's poll is what notices.
            let ready = view.as_ref().is_some_and(|view| view.i_am_ready);
            matchmaking.set_lobby_member_data(
                lobby,
                lobby::READY_KEY,
                if ready { "" } else { lobby::READY_YES },
            );
        }
        lobby::LobbyCommand::Launch => {
            let Some(lobby) = lobby else { return };
            let Some(settings) = settings.as_mut() else {
                return;
            };
            // Re-checked here rather than trusted to the button's tone: a
            // synthetic activation or a stale frame must not launch a lobby
            // whose crew stopped being ready.
            if !view.as_ref().is_some_and(|view| view.can_launch()) {
                return;
            }
            settings.launch_at = Some(time.elapsed());
            matchmaking.set_lobby_data(
                lobby,
                lobby::LAUNCH_AT_KEY,
                &time.elapsed().as_millis().to_string(),
            );
            info!("launching in {}s", lobby::LAUNCH_COUNTDOWN.as_secs());
        }
        lobby::LobbyCommand::CancelLaunch => {
            let Some(lobby) = lobby else { return };
            if let Some(settings) = settings.as_mut() {
                settings.launch_at = None;
            }
            matchmaking.delete_lobby_data(lobby, lobby::LAUNCH_AT_KEY);
            info!("launch cancelled");
        }
        lobby::LobbyCommand::CloseSlot | lobby::LobbyCommand::OpenSlot => {
            let Some(lobby) = lobby else { return };
            let Some(settings) = settings.as_mut() else {
                return;
            };
            let occupied = view.as_ref().map(|view| view.occupied()).unwrap_or(1);
            let open_slots = match command {
                lobby::LobbyCommand::CloseSlot
                    if lobby::can_close(occupied, settings.open_slots) =>
                {
                    settings.open_slots - 1
                }
                lobby::LobbyCommand::OpenSlot if lobby::can_open(settings.open_slots) => {
                    settings.open_slots + 1
                }
                // The button should not have been live; nothing to do.
                _ => return,
            };
            settings.open_slots = open_slots;
            matchmaking.set_lobby_data(lobby, lobby::OPEN_SLOTS_KEY, &open_slots.to_string());
        }
        lobby::LobbyCommand::Invite => {
            let Some(lobby) = lobby else { return };
            // Friends-scoped, not owner-scoped, so a guest can invite too.
            invite_friend(&client, lobby);
        }
        lobby::LobbyCommand::Leave => {
            // The host's lobby and a guest's membership unwind through the
            // same two helpers the session teardown already uses, so there is
            // one place that knows how to let go of each.
            if i_am_host {
                close_host(&mut commands);
            } else {
                abandon_join(&mut commands);
            }
            commands.remove_resource::<lobby::LobbyView>();
            commands.remove_resource::<lobby::LobbySettings>();
        }
    }
}

/// Reads the lobby out of Steam into [`lobby::LobbyView`] for the UI.
///
/// Polls rather than reacting to `LobbyDataUpdate`: that callback only says
/// "something in this lobby changed", so reacting to it still means re-reading
/// everything, and a missed callback would leave the screen stale forever.
/// Four members times a couple of string reads per frame is nothing, and the
/// `PartialEq` compare below is what keeps the *screen* from being rebuilt
/// unless something really moved.
#[allow(clippy::too_many_arguments)]
fn poll_lobby_view(
    mut commands: Commands,
    client: Res<Client>,
    time: Res<Time<Real>>,
    hosted: Option<Res<HostedLobby>>,
    joined: Option<Res<JoinedLobby>>,
    settings: Option<Res<lobby::LobbySettings>>,
    existing: Option<ResMut<lobby::LobbyView>>,
    mut first_seen: Local<Option<Duration>>,
) {
    let Some(lobby) = hosted.map(|hosted| hosted.0).or(joined.map(|j| j.0)) else {
        return;
    };
    let matchmaking = client.matchmaking();
    let me = client.user().steam_id();
    let host = matchmaking.lobby_owner(lobby);

    let members: Vec<(SteamId, bool)> = matchmaking
        .lobby_members(lobby)
        .into_iter()
        .map(|member| {
            let ready = matchmaking
                .get_lobby_member_data(lobby, member, lobby::READY_KEY)
                .is_some_and(|value| value == lobby::READY_YES);
            (member, ready)
        })
        .collect();

    let open_slots = matchmaking
        .lobby_data(lobby, lobby::OPEN_SLOTS_KEY)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(LOBBY_CAPACITY);
    let launched = matchmaking
        .lobby_data(lobby, lobby::STATE_KEY)
        .is_some_and(|state| state == lobby::STATE_PLAYING);

    // A guest measures the countdown from when *it* first saw `launch_at`,
    // because the host's clock is not this process's clock. The host uses its
    // own recorded instant, which is the one that actually fires.
    let countdown = if matchmaking
        .lobby_data(lobby, lobby::LAUNCH_AT_KEY)
        .is_some()
    {
        let started = settings
            .as_ref()
            .and_then(|settings| settings.launch_at)
            .unwrap_or_else(|| *first_seen.get_or_insert(time.elapsed()));
        lobby::remaining(started, time.elapsed())
    } else {
        *first_seen = None;
        None
    };

    let view = lobby::LobbyView {
        slots: lobby::slots(&members, host, open_slots),
        open_slots,
        i_am_host: me == host,
        i_am_ready: members
            .iter()
            .any(|(member, ready)| *member == me && *ready),
        countdown,
        launched,
        // Steam hands ownership to somebody else when an owner leaves, so a
        // lobby that no longer lists its host at all is one whose host quit.
        host_left: !members.iter().any(|(member, _)| *member == host),
    };

    match existing {
        // Only mark it changed when something really changed, or the screen
        // would be despawned and rebuilt every frame.
        Some(existing) if *existing == view => {}
        Some(mut existing) => *existing = view,
        None => commands.insert_resource(view),
    }
}

/// The host's countdown, and the moment it opens the lab.
///
/// Host-authoritative: `set_lobby_data` is owner-only, so there is exactly one
/// writer of the decision and no ordering question. A guest un-readying is
/// noticed here, not acted on there.
fn drive_host_countdown(
    client: Res<Client>,
    // `Time<Real>`, not `Time<Virtual>`: `--speed` scales the simulation and
    // must not make a lobby countdown finish early.
    time: Res<Time<Real>>,
    hosted: Res<HostedLobby>,
    view: Res<lobby::LobbyView>,
    mut settings: ResMut<lobby::LobbySettings>,
    mut app_state: ResMut<NextState<AppState>>,
    mut screen: ResMut<NextState<crate::menu::MenuScreen>>,
) {
    let lobby = hosted.0;
    let matchmaking = client.matchmaking();

    // Steam admits members up to the lobby's own capacity, so closing seats
    // has to stop the door as well as grey out a row. Only on change, so this
    // is not an FFI call every frame.
    let joinable = lobby::has_room(view.occupied(), settings.open_slots);
    if joinable != settings.joinable {
        matchmaking.set_lobby_joinable(lobby, joinable);
        settings.joinable = joinable;
    }

    let Some(started) = settings.launch_at else {
        return;
    };
    // Somebody took their ready back — the countdown stops for everyone,
    // which is the whole point of it being three seconds rather than none.
    if !view.everyone_ready() {
        settings.launch_at = None;
        matchmaking.delete_lobby_data(lobby, lobby::LAUNCH_AT_KEY);
        info!("launch cancelled — the crew is no longer ready");
        return;
    }

    if lobby::remaining(started, time.elapsed()).is_none() {
        settings.launch_at = None;
        matchmaking.delete_lobby_data(lobby, lobby::LAUNCH_AT_KEY);
        // `serve_existing_lobby` builds the transport on the way in and
        // publishes `state=playing`, which is what tells the guests to dial.
        app_state.set(AppState::Playing);
        screen.set(crate::menu::MenuScreen::Hidden);
    }
}

/// A guest follows the host out of the lobby and into the lab.
///
/// Sets up the ordinary connecting state. [`start_joining_steam`] notices that
/// this guest is already a member and dials the host directly; asking Steam to
/// join the lobby a second time can be rejected once the host closes the final
/// empty seat for a full duo. The host-builds-transport-before-guest-dials gap
/// is already covered by [`JOIN_ATTEMPTS`], which exists for precisely this
/// race.
fn follow_host_launch(
    // Optional, and `notice_host_left` is why: it removes `LobbyView` when the
    // host walks away, and a run condition checked before the chain started
    // would still let this run in the same frame against a resource that is
    // already gone.
    view: Option<Res<lobby::LobbyView>>,
    // Optional too: `notice_host_left` -> `abandon_join` removes this, and the
    // chain's run condition was evaluated before that happened.
    joined: Option<Res<JoinedLobby>>,
    mut mode: ResMut<super::LaunchMode>,
    mut app_state: ResMut<NextState<AppState>>,
) {
    let (Some(view), Some(joined)) = (view, joined) else {
        return;
    };
    if view.i_am_host || !view.launched {
        return;
    }
    info!("the host opened the lab — joining");
    *mode = super::LaunchMode::JoinSteam(joined.0);
    app_state.set(AppState::Connecting);
}

/// Tells a guest their host walked away, rather than leaving them waiting.
fn notice_host_left(
    mut commands: Commands,
    // Optional for the same reason as above: this system removes the resource
    // it reads, so a second run before the next poll must be a no-op.
    view: Option<Res<lobby::LobbyView>>,
    mut failed: MessageWriter<ConnectFailed>,
    mut app_state: ResMut<NextState<AppState>>,
) {
    let Some(view) = view else { return };
    if view.i_am_host || !view.host_left || view.launched {
        return;
    }
    warn!("the host left the lobby");
    abandon_join(&mut commands);
    commands.remove_resource::<lobby::LobbyView>();
    failed.write(ConnectFailed {
        reason: "the host left the lobby".to_string(),
    });
    app_state.set(AppState::MainMenu);
}

/// Reacts to a Steam overlay invite being accepted.
///
/// Deliberately not gated by a run condition: this callback fires whenever
/// Steam decides it does, which is why the two cases that cannot be served
/// are handled *inside* and say so out loud, the same way
/// `net::warn_if_steam_unavailable` does. Silently doing nothing is the one
/// response this module has already been punished for.
fn handle_lobby_join_requested(
    mut commands: Commands,
    mut events: MessageReader<SteamworksEvent>,
    mut mode: ResMut<super::LaunchMode>,
    // Optional so the timing rules below can be tested with no Steam at all;
    // in the real app `main.rs` only adds this plugin once Steam is up.
    client: Option<Res<Client>>,
    current: Res<State<AppState>>,
    mut app_state: ResMut<NextState<AppState>>,
    // Optional for the same reason `client` is: the timing tests drive this
    // system without the rest of the app around it.
    mut destination: Option<ResMut<crate::legal::LaunchDestination>>,
    first_run: Option<Res<crate::tutorial::first_run::FirstRun>>,
    first_session: Option<Res<crate::tutorial::first_run::FirstRunSession>>,
    session: Option<Res<crate::session::SessionKind>>,
) {
    for event in events.read() {
        let SteamworksEvent::CallbackResult(CallbackResult::GameLobbyJoinRequested(request)) =
            event
        else {
            continue;
        };

        // Keep an accepted invite during first-run practice without changing
        // the live solo transport. The menu applies it after teardown.
        if *current.get() == AppState::FirstRunTraining
            || (*current.get() == AppState::Playing
                && first_session.is_some()
                && session.as_deref() == Some(&crate::session::SessionKind::Training))
        {
            commands.insert_resource(crate::tutorial::first_run::DeferredJoin(
                super::LaunchMode::JoinSteam(request.lobby_steam_id),
            ));
            continue;
        }

        // Refused mid-game — but not for the reason this comment used to
        // give. There *is* an `OnExit(AppState::Playing)` now, in about twenty
        // places (`net::close_session_transport`, `session::clear_session_
        // state`, every `until_we_leave_the_lab()`), so teardown is real.
        //
        // The live problem is ordering: this handler sets `LaunchMode::
        // JoinSteam` and `AppState::Connecting` in the same frame, and
        // `close_session_transport` matches on `*mode` when the exit runs — so
        // it would read the *new* mode, try to tear down a `RenetClient` that
        // does not exist, and leave the old `RenetServer` listening. Serving
        // a lab and dialling one at the same time is the replication loop
        // replicon warns about by name. Making lab-to-lab hopping work means
        // sequencing teardown-then-dial across two transitions, which is its
        // own change; every other way into a lab already works.
        if *current.get() == AppState::Playing {
            warn!(
                "ignoring a Steam invite to lobby {:?}: already in a lab — \
                 quit to the menu first",
                request.lobby_steam_id
            );
            continue;
        }

        // A second invite while the first is still in flight re-targets it,
        // so the half-open client and the lobby already joined have to go.
        abandon_join(&mut commands);

        info!(
            "accepting a Steam invite to lobby {:?}",
            request.lobby_steam_id
        );
        *mode = super::LaunchMode::JoinSteam(request.lobby_steam_id);

        match *current.get() {
            // Not while the chemistry is still parsing: `chem_data::finish_
            // loading` only runs `in_state(AppState::Loading)`, so moving the
            // state here would strand it and the lab would come up with no
            // `ChemDb` at all. `finish_loading` routes a `JoinSteam` mode
            // straight to `Connecting` itself, so the hand-off just happens a
            // few frames later instead.
            AppState::Loading => {}
            // Not while a legal gate is up either, for a sharper reason: the
            // agreement is the one thing that must gate every way into the
            // game, and setting the state here would step straight over it.
            // The launch already has a remembered destination, so re-point that
            // instead and let the gate's own hand-off dial once the player is
            // through. `chem_data::finish_loading` has already run by now, so
            // nothing else will recompute it.
            AppState::Agreement | AppState::PreRelease => {
                if let Some(destination) = destination.as_mut() {
                    destination.0 = if first_run.as_ref().is_some_and(|first| first.pending()) {
                        AppState::FirstRunTraining
                    } else {
                        AppState::Connecting
                    };
                }
            }
            // Already dialling somebody. The state is not changing, so
            // `OnEnter(AppState::Connecting)` — and with it
            // `start_joining_steam` — will not fire again, and the newly
            // accepted lobby would never be dialled. Do it directly instead.
            AppState::Connecting => {
                if let Some(client) = client.as_deref() {
                    begin_lobby_join(&mut commands, client, request.lobby_steam_id);
                }
            }
            _ => app_state.set(AppState::Connecting),
        }
    }
}

fn already_in_lobby(joined: Option<&JoinedLobby>, lobby: LobbyId) -> bool {
    joined.is_some_and(|joined| joined.0 == lobby)
}

fn start_joining_steam(
    mode: Res<super::LaunchMode>,
    client: Res<Client>,
    channels: Res<RepliconChannels>,
    time: Res<Time<Real>>,
    joined: Option<Res<JoinedLobby>>,
    mut commands: Commands,
    mut failed: MessageWriter<ConnectFailed>,
) {
    let super::LaunchMode::JoinSteam(lobby) = *mode else {
        return;
    };
    if already_in_lobby(joined.as_deref(), lobby) {
        let host = client.matchmaking().lobby_owner(lobby);
        commands.insert_resource(SteamJoinAttempt {
            lobby,
            host,
            attempts_left: JOIN_ATTEMPTS - 1,
            dialed_at: time.elapsed(),
            retry_at: None,
        });
        dial_host(&mut commands, &client, &channels, lobby, host, &mut failed);
        return;
    }
    begin_lobby_join(&mut commands, &client, lobby);
}

/// Asks Steam to put us in the lobby; [`poll_lobby_join`] picks it up from
/// there.
///
/// Split out of [`start_joining_steam`] because
/// [`handle_lobby_join_requested`] has to be able to do this itself: an
/// invite accepted while *already* on the Connecting screen does not change
/// `AppState`, and Bevy does not run enter/exit schedules for a same-state
/// transition — so `OnEnter(AppState::Connecting)` would never fire and the
/// second lobby would never be dialled at all.
fn begin_lobby_join(commands: &mut Commands, client: &Client, lobby: LobbyId) {
    let (tx, rx) = std::sync::mpsc::channel();
    client.matchmaking().join_lobby(lobby, move |result| {
        let _ = tx.send(result);
    });
    commands.insert_resource(PendingLobbyJoin(Mutex::new(rx)));
    info!("joining Steam lobby {lobby:?}...");
}

fn poll_lobby_join(
    mut commands: Commands,
    pending: Res<PendingLobbyJoin>,
    client: Res<Client>,
    account: Res<super::LocalAccount>,
    channels: Res<RepliconChannels>,
    time: Res<Time<Real>>,
    mut app_state: ResMut<NextState<AppState>>,
    mut failed: MessageWriter<ConnectFailed>,
) {
    let Ok(result) = pending.0.lock().unwrap().try_recv() else {
        return;
    };
    commands.remove_resource::<PendingLobbyJoin>();

    let lobby = match result {
        Ok(lobby) => lobby,
        Err(()) => {
            error!("could not join the Steam lobby — it may be full or no longer open");
            failed.write(ConnectFailed {
                reason: "could not join the lobby — it may be full or no longer open".to_string(),
            });
            return;
        }
    };

    let expected_protocol = format!("{:016x}", super::PROTOCOL_ID);
    let advertised_protocol = client.matchmaking().lobby_data(lobby, PROTOCOL_LOBBY_KEY);
    if advertised_protocol.as_deref() != Some(expected_protocol.as_str()) {
        client.matchmaking().leave_lobby(lobby);
        let reason = match advertised_protocol {
            Some(_) => "the host is running an incompatible chemistry build",
            None => "the host did not publish a chemistry compatibility fingerprint",
        };
        error!("refusing Steam lobby {lobby:?}: {reason}");
        failed.write(ConnectFailed {
            reason: reason.to_string(),
        });
        return;
    }

    // The host's own cap, which Steam knows nothing about: `create_lobby`
    // always asks for the full four, and steamworks exposes no setter for
    // Steam's member limit, so a closed seat is our `open_slots` key. Checked
    // after Steam already admitted us, hence the -1 for our own membership.
    // This is where "the lobby is full" reaches a player, and it covers a late
    // join into a running lab as much as a pre-game one.
    let open_slots = client
        .matchmaking()
        .lobby_data(lobby, lobby::OPEN_SLOTS_KEY)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(LOBBY_CAPACITY);
    let occupied = client
        .matchmaking()
        .lobby_member_count(lobby)
        .saturating_sub(1);
    if !lobby::has_room(occupied, open_slots) {
        client.matchmaking().leave_lobby(lobby);
        error!("refusing Steam lobby {lobby:?}: it is full");
        failed.write(ConnectFailed {
            reason: "the lobby is full".to_string(),
        });
        return;
    }

    let host = client.matchmaking().lobby_owner(lobby);
    commands.insert_resource(JoinedLobby(lobby));

    // A guest the host's save has no look for builds one before taking a
    // seat, even joining a lab already running: `follow_host_launch` dials
    // from the crew screen the moment they are done.
    let saved_look = client
        .matchmaking()
        .lobby_data(lobby, lobby::LOOKS_KEY)
        .is_some_and(|looks| looks.contains(&account.id.to_string()));
    if !saved_look {
        info!("joined Steam lobby {lobby:?} — building a look first");
        commands.insert_resource(NeedsLook);
        app_state.set(AppState::Lobby);
        return;
    }
    commands.remove_resource::<NeedsLook>();

    // The host has not opened the lab yet, so there is nothing to dial: wait
    // in the crew screen with everyone else and ready up. `follow_host_launch`
    // dials the moment `state` flips to `playing`. A lab already running skips
    // this entirely, which is what keeps late joining a straight dial.
    let in_pregame = client
        .matchmaking()
        .lobby_data(lobby, lobby::STATE_KEY)
        .as_deref()
        == Some(lobby::STATE_LOBBY);
    if in_pregame {
        info!("joined Steam lobby {lobby:?} — waiting for the host to launch");
        app_state.set(AppState::Lobby);
        return;
    }

    commands.insert_resource(SteamJoinAttempt {
        lobby,
        host,
        attempts_left: JOIN_ATTEMPTS - 1,
        dialed_at: time.elapsed(),
        retry_at: None,
    });
    dial_host(&mut commands, &client, &channels, lobby, host, &mut failed);
}

/// Opens the P2P connection to the host and hands it to renet.
///
/// Split out of [`poll_lobby_join`] because [`retry_steam_join`] has to do
/// exactly the same thing again — see [`JOIN_ATTEMPTS`].
fn dial_host(
    commands: &mut Commands,
    client: &Client,
    channels: &RepliconChannels,
    lobby: LobbyId,
    host: SteamId,
    failed: &mut MessageWriter<ConnectFailed>,
) {
    // `false`: Steam Networking Sockets is not one of the reliable-socket
    // cases (in-memory, WebSocket) `RenetClient::new`'s second argument
    // exists for — same as the direct/LAN netcode transport, renet's own
    // reliable channels do the retransmission work. Matches renet2_steam's
    // own echo client example.
    let renet_client = RenetClient::new(
        ConnectionConfig::from_channels(channels.server_configs(), channels.client_configs()),
        false,
    );
    match SteamClientTransport::new(client, &host) {
        Ok(transport) => {
            commands.insert_resource(renet_client);
            commands.insert_resource(transport);
            info!("joining the lab over Steam (lobby {lobby:?}, host {host:?})");
        }
        Err(e) => {
            // A synchronous failure here is `connect_p2p` refusing to hand
            // back a handle at all, which no amount of retrying fixes —
            // unlike the host-side rejection `report_join_failure_steam`
            // retries through.
            error!("could not reach the host over Steam: {e:?}");
            failed.write(ConnectFailed {
                reason: format!("could not reach the host over Steam: {e:?}"),
            });
        }
    }
}

/// Opens Steam's own invite dialog for the lobby currently being hosted.
///
/// Not wired to any button yet — a friend can already be invited through
/// Steam's own overlay/friends-list UI without this, since `create_lobby`
/// alone is enough for Steam to know the lobby exists. This is here for the
/// in-game "invite" button that's a natural follow-up.
#[allow(dead_code)]
pub fn invite_friend(client: &Client, lobby: LobbyId) {
    client.friends().activate_invite_dialog(lobby);
}

#[cfg(test)]
mod tests {
    use bevy::state::app::StatesPlugin;
    use bevy_steamworks::{GameLobbyJoinRequested, SteamId};

    use super::*;
    use crate::net::LaunchMode;

    const LOBBY: u64 = 109_775_241_234_567_890;

    /// The invite handler alone, with no Steam anywhere.
    ///
    /// Possible only because `handle_lobby_join_requested` never touches
    /// `Res<Client>` — the callback has already been turned into a plain
    /// message by the time it gets here, which is exactly what makes the
    /// timing rules below testable at all.
    fn invite_app(state: AppState) -> App {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .init_resource::<LaunchMode>()
            // Present so the legal-gate arm has something to re-point; the real
            // app gets this from `chem_data::finish_loading`.
            .init_resource::<crate::legal::LaunchDestination>()
            .add_message::<SteamworksEvent>()
            .add_systems(Update, handle_lobby_join_requested);
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(state);
        // One to apply the state, one for the handler to run in.
        app.update();
        app
    }

    fn accept_invite(app: &mut App) {
        app.world_mut()
            .write_message(SteamworksEvent::CallbackResult(
                CallbackResult::GameLobbyJoinRequested(GameLobbyJoinRequested {
                    lobby_steam_id: LobbyId::from_raw(LOBBY),
                    friend_steam_id: SteamId::from_raw(7),
                }),
            ));
        app.update();
        app.update();
    }

    fn state(app: &App) -> AppState {
        *app.world().resource::<State<AppState>>().get()
    }

    #[test]
    fn an_invite_accepted_while_loading_waits_for_the_chemistry() {
        // Moving to `Connecting` here would strand
        // `chem_data::finish_loading`, which only runs `in_state(Loading)` —
        // the lab would come up with no `ChemDb` at all. The mode is still
        // recorded, because `next_state_after_loading` is what picks the
        // deferred hand-off up.
        let mut app = invite_app(AppState::Loading);
        accept_invite(&mut app);

        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY)),
            "the invite must still be remembered"
        );
        assert_eq!(
            state(&app),
            AppState::Loading,
            "the chemistry must be allowed to finish parsing first"
        );
    }

    /// The agreement gates every way into the game, and an invite is the way
    /// most likely to be used to step over one: it arrives unprompted, from
    /// outside the process. The launch must be re-pointed and left waiting.
    #[test]
    fn an_invite_accepted_at_a_legal_gate_waits_behind_it() {
        for gate in [AppState::Agreement, AppState::PreRelease] {
            let mut app = invite_app(gate);
            accept_invite(&mut app);

            assert_eq!(
                *app.world().resource::<LaunchMode>(),
                LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY)),
                "{gate:?}: the invite must still be remembered"
            );
            assert_eq!(
                state(&app),
                gate,
                "{gate:?}: the gate must not be stepped over"
            );
            assert_eq!(
                app.world().resource::<crate::legal::LaunchDestination>().0,
                AppState::Connecting,
                "{gate:?}: the launch must be dialling once the player is through"
            );
        }
    }

    #[test]
    fn an_invite_accepted_at_the_menu_starts_connecting() {
        let mut app = invite_app(AppState::MainMenu);
        accept_invite(&mut app);

        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY))
        );
        assert_eq!(state(&app), AppState::Connecting);
    }

    #[test]
    fn a_newcomers_invite_keeps_training_after_the_legal_gates() {
        for gate in [AppState::Agreement, AppState::PreRelease] {
            let mut app = invite_app(gate);
            app.insert_resource(crate::tutorial::first_run::FirstRun::pending_for_test());
            accept_invite(&mut app);
            assert_eq!(state(&app), gate);
            assert_eq!(
                app.world().resource::<crate::legal::LaunchDestination>().0,
                AppState::FirstRunTraining
            );
            assert_eq!(
                *app.world().resource::<LaunchMode>(),
                LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY))
            );
        }
    }

    #[test]
    fn invites_during_the_first_training_session_are_deferred_without_retargeting_transport() {
        for stage in [AppState::FirstRunTraining, AppState::Playing] {
            let mut app = invite_app(stage);
            app.insert_resource(crate::session::SessionKind::Training);
            app.insert_resource(crate::tutorial::first_run::FirstRunSession);
            accept_invite(&mut app);
            assert_eq!(state(&app), stage);
            assert_eq!(
                *app.world().resource::<LaunchMode>(),
                LaunchMode::Singleplayer
            );
            assert_eq!(
                app.world()
                    .resource::<crate::tutorial::first_run::DeferredJoin>()
                    .0,
                LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY))
            );
        }
    }

    #[test]
    fn a_second_invite_while_connecting_re_targets_the_first() {
        // The dialling itself needs Steam and cannot be checked here, but the
        // re-target must at least be recorded — and the state must stay put,
        // since a same-state transition would not re-run
        // `OnEnter(AppState::Connecting)` anyway. That is exactly why
        // `handle_lobby_join_requested` calls `begin_lobby_join` itself in
        // this case rather than leaning on the state machine.
        let mut app = invite_app(AppState::Connecting);
        app.world_mut()
            .insert_resource(LaunchMode::JoinSteam(LobbyId::from_raw(1)));
        accept_invite(&mut app);

        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY)),
            "the newer invite must win"
        );
        assert_eq!(state(&app), AppState::Connecting);
    }

    /// Drives `follow_host_launch`/`notice_host_left` with no Steam at all.
    ///
    /// Possible because both read only a hand-buildable `LobbyView` and
    /// `JoinedLobby` — the same trick that makes the invite-timing tests above
    /// work without a Steam client.
    fn guest_app(view: lobby::LobbyView) -> App {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .init_resource::<LaunchMode>()
            .add_message::<ConnectFailed>()
            .insert_resource(view)
            .insert_resource(JoinedLobby(LobbyId::from_raw(LOBBY)))
            .add_systems(Update, (follow_host_launch, notice_host_left));
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Lobby);
        app.update();
        app
    }

    fn crew(host_ready: bool, guest_ready: bool) -> [lobby::Slot; LOBBY_CAPACITY] {
        lobby::slots(
            &[
                (SteamId::from_raw(1), host_ready),
                (SteamId::from_raw(2), guest_ready),
            ],
            SteamId::from_raw(1),
            LOBBY_CAPACITY,
        )
    }

    #[test]
    fn a_guest_follows_the_host_into_the_game() {
        // The whole pre-game hand-off: the host published `state=playing`, so
        // the guest dials through the ordinary `Connecting` path rather than
        // needing any new synchronisation.
        let mut app = guest_app(lobby::LobbyView {
            slots: crew(false, true),
            launched: true,
            ..default()
        });
        app.update();

        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::JoinSteam(LobbyId::from_raw(LOBBY)),
            "the guest must dial the lobby it is already in"
        );
        assert_eq!(state(&app), AppState::Connecting);
    }

    #[test]
    fn a_duo_guest_does_not_rejoin_the_lobby_after_the_host_closes_two_seats() {
        let lobby = LobbyId::from_raw(LOBBY);
        let joined = JoinedLobby(lobby);

        assert!(
            !lobby::has_room(2, 2),
            "the launched duo has no spare seat for a new member"
        );
        assert!(
            already_in_lobby(Some(&joined), lobby),
            "the existing guest must bypass Steam admission and dial the host directly"
        );
        assert!(!already_in_lobby(
            Some(&joined),
            LobbyId::from_raw(LOBBY + 1)
        ));
    }

    #[test]
    fn a_guest_waits_while_the_host_is_still_gathering() {
        // Nothing to dial until the host launches, so the guest must stay in
        // the crew screen rather than timing out against a lab that is not up.
        let mut app = guest_app(lobby::LobbyView {
            slots: crew(false, true),
            launched: false,
            ..default()
        });
        app.update();

        assert_eq!(state(&app), AppState::Lobby);
        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::Singleplayer,
            "no dial should have been set up yet"
        );
    }

    /// Replaces the deleted `menu::a_guest_gets_no_save_of_their_own`, which
    /// used the address screen. Same invariant, on the path that carries it
    /// now: a guest reads the host's notebook and career, so handing them a
    /// slot would mean writing someone else's lab to their disk.
    #[test]
    fn a_guest_following_the_host_opens_no_save_of_their_own() {
        let mut app = guest_app(lobby::LobbyView {
            slots: crew(false, true),
            launched: true,
            ..default()
        });
        app.update();

        assert_eq!(state(&app), AppState::Connecting);
        assert!(
            app.world()
                .get_resource::<crate::saves::SaveSlot>()
                .is_none(),
            "a guest must not open a save of their own"
        );
    }

    #[test]
    fn a_guest_whose_host_walks_away_is_told_rather_than_left_waiting() {
        // The lobby outlives its owner in Steam's model, so a guest can sit in
        // a lobby whose host quit. Silence is the failure mode this whole
        // module has been punished for before.
        let mut app = guest_app(lobby::LobbyView {
            slots: crew(false, true),
            host_left: true,
            ..default()
        });
        app.update();

        assert_eq!(state(&app), AppState::MainMenu);
        let failures = app.world().resource::<Messages<ConnectFailed>>();
        assert_eq!(failures.len(), 1, "the guest must be told why");
    }

    #[test]
    fn an_invite_accepted_mid_game_is_refused() {
        // Not because teardown is missing — it exists — but because this
        // handler retargets `LaunchMode` before `close_session_transport`
        // reads it on the way out, so the old server would be left listening
        // while a client dialled. See the handler for the full ordering.
        let mut app = invite_app(AppState::Playing);
        app.world_mut().insert_resource(LaunchMode::HostSteam);
        accept_invite(&mut app);

        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::HostSteam,
            "a host must not be turned into a guest of someone else's lab"
        );
        assert_eq!(state(&app), AppState::Playing);
    }
}
