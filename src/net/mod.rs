//! Co-op networking.
//!
//! Follows replicon's recommended shape rather than running two worlds: there
//! is one set of game systems, and authority is decided by a run condition.
//! `ClientState::Disconnected` reads as "not a remote client", which is true
//! for both a dedicated server *and* singleplayer — so the singleplayer game
//! is the same code path with nobody connected, not a special case.
//!
//! What is replicated is the physical lab: containers and what is in them,
//! machine occupancy, and the crew at the counter. That is what two chemists
//! need to see the same version of.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::SystemTime;

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use bevy_replicon::shared::backend::connected_client::NetworkId;
use bevy_replicon_renet::netcode::{
    ClientAuthentication, NetcodeClientTransport, NetcodeServerTransport, ServerAuthentication,
    ServerConfig,
};
use bevy_replicon_renet::renet::{ConnectionConfig, DisconnectReason};
// `RenetServer`/`RenetClient` come from bevy_renet's re-export, not raw renet:
// only the bevy wrappers are resources.
use bevy_replicon_renet::{RenetChannelsExt, RenetClient, RenetServer, RepliconRenetPlugins};
use rand::RngExt;
use serde::{Deserialize, Serialize};

use crate::body::{Bloodstream, Body};
use crate::character_lab::{LocomotionPreview, TestSubject};
use crate::chem_world::ChemicalPuddle;
use crate::containers::{
    ActiveHand, ArmedCharge, Container, HeldBy, InSlot, InSlotB, InSlotC, InventorySlot, Stored,
};
use crate::crew::{AtCounter, CrewAppearance, CrewMember, NeedsMedicalEvacuation, StationResident};
use crate::cult::{CultHerald, CultVisual, Cultist, RitualAnchor, RitualFocus};
use crate::door::{Corroded, Door};
use crate::hazards::{ActiveHazard, SmokeCloud, SmokeOwner, SmokePayload};
use crate::interaction::Interactable;
use crate::machines::{
    AgitationRun, Buffer, DispenseAmount, HplcReport, Machine, Overclock, Overclocked,
    Thermostat,
};
use crate::orders::{CrisisOrder, DevelopmentOrder, Order};
use crate::player::{Player, PlayerAccount};
use crate::produce::Produce;
use crate::rogue_security::Deterrent;
use crate::showdown::{Assailant, Breach};
use crate::social::{
    ConversationHistory, EvidenceItem, EvidenceLockbox, PersonalFavor, PublicRelationship,
    SocialParcel,
};
use crate::speech::Speech;
use crate::AppState;

/// Plain-text co-op debug logging, for handing a session's networking
/// activity to whoever (or whatever AI) is diagnosing a problem.
pub mod diagnostics;
pub mod lobby;
pub mod steam;

/// Explicit revision for replicated Rust types that are not represented by
/// the authored chemistry catalogs below. Bump it when one of those wire
/// shapes changes incompatibly.
const PROTOCOL_REVISION: u64 = 79;

/// FNV-1a is deliberately small and `const`: the protocol id is derived at
/// compile time from every catalog whose list position crosses the wire.
/// That closes the dangerous gap where two builds could share a hand-written
/// revision while interpreting the same `ReagentId`, `ReactionId` or
/// `ProduceId` as different things.
const fn fingerprint_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut index = 0;
    while index < bytes.len() {
        hash ^= bytes[index] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        index += 1;
    }
    hash
}

const fn chemistry_protocol_id(
    reagents: &[u8],
    reactions: &[u8],
    produce: &[u8],
    statuses: &[u8],
    containers: &[u8],
    revision: u64,
) -> u64 {
    let hash = fingerprint_bytes(0xcbf2_9ce4_8422_2325, &revision.to_le_bytes());
    let hash = fingerprint_bytes(hash, reagents);
    let hash = fingerprint_bytes(hash, reactions);
    let hash = fingerprint_bytes(hash, produce);
    let hash = fingerprint_bytes(hash, statuses);
    let hash = fingerprint_bytes(hash, crate::bench::CATALOG_RON.as_bytes());
    fingerprint_bytes(hash, containers)
}

pub(super) const PROTOCOL_ID: u64 = chemistry_protocol_id(
    include_bytes!("../../assets/data/chem.reagents.ron"),
    include_bytes!("../../assets/data/chem.reactions.ron"),
    include_bytes!("../../assets/data/station.produce.ron"),
    chem_sim::StatusKind::NETWORK_SCHEMA.as_bytes(),
    crate::containers::ContainerKind::NETWORK_SCHEMA.as_bytes(),
    PROTOCOL_REVISION,
);
const DEFAULT_PORT: u16 = 5327;
/// The host is a local chemist, leaving three network seats in a four-person
/// lab. Both direct and Steam transports use this same value.
const MAX_REMOTE_CLIENTS: usize = 3;

const ACCOUNT_FILE_VERSION: u32 = 1;
const ACCOUNT_FILE: &str = "account.ron";

/// Stable identity for one local ChemGame installation/profile.
///
/// This is intentionally independent of a socket, Steam lobby, save slot, or
/// player entity: all four are temporary. It is public information used to
/// reconnect the right chemist and restore that chemist's inventory. LAN's
/// unsecure transport means it is not a cryptographic login credential.
#[derive(
    Component,
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
)]
pub struct AccountId([u8; 16]);

impl AccountId {
    fn random() -> Self {
        let mut bytes = [0; 16];
        rand::rng().fill(&mut bytes);
        // Reserve all-zero as the invalid/default value used by migrations.
        if bytes == [0; 16] {
            bytes[0] = 1;
        }
        Self(bytes)
    }

    #[cfg(test)]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    fn is_valid(self) -> bool {
        self.0 != [0; 16]
    }
}

impl std::fmt::Display for AccountId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// This process's persistent account identity.
#[derive(Resource, Clone, Copy, Debug)]
pub struct LocalAccount {
    pub id: AccountId,
}

impl Default for LocalAccount {
    fn default() -> Self {
        // Tests and small plugin-only apps get a valid ephemeral identity but
        // never touch the user's profile on disk.
        Self {
            id: AccountId::random(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct AccountFile {
    version: u32,
    id: AccountId,
}

impl LocalAccount {
    /// Loads the cross-save account, creating it once on first launch.
    pub fn load_or_create() -> Self {
        let path = crate::saves::saves_root().join(ACCOUNT_FILE);
        if let Some(text) = crate::saves::read_slot_text(&path) {
            match ron::from_str::<AccountFile>(&text) {
                Ok(file) if file.version <= ACCOUNT_FILE_VERSION && file.id.is_valid() => {
                    return Self { id: file.id };
                }
                Ok(_) => warn!("ignoring invalid account identity in {}", path.display()),
                Err(error) => warn!("ignoring unreadable {}: {error}", path.display()),
            }
        }

        let account = Self::default();
        let file = AccountFile {
            version: ACCOUNT_FILE_VERSION,
            id: account.id,
        };
        match ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default()) {
            Ok(text) => crate::saves::write_slot_text(&path, &text),
            Err(error) => warn!("could not serialize account identity: {error}"),
        }
        account
    }
}

/// Server-side binding between an authorized connection and a persistent
/// account. A connection is not allowed to spawn/control a chemist before this
/// component exists.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectedAccount(pub AccountId);

#[derive(Message, Clone, Copy, Debug, Serialize, Deserialize)]
struct AccountHello {
    account: AccountId,
    /// The look just built in the character creator, if this guest needed
    /// one. Otherwise the host's save already has theirs.
    look: Option<CrewAppearance>,
}

#[derive(Message, Clone, Debug, Serialize, Deserialize)]
enum AccountDecision {
    Accepted { account: AccountId },
    Rejected { reason: String },
}

/// How this process was launched.
///
/// `Host`/`Join` dial an address directly over the LAN/dev transport
/// (`start_hosting`/`start_joining` below); `HostSteam`/`JoinSteam` go
/// through Steam Networking Sockets instead (`steam::start_hosting_steam`/
/// `steam::start_joining_steam`) — see `steam`'s module doc for why the two
/// transports coexist rather than one replacing the other.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LaunchMode {
    /// One chemist, no sockets. Server logic runs locally.
    #[default]
    Singleplayer,
    /// Listen server over the direct/LAN transport. **Development and testing
    /// only** — reached from `--host`, never from the menu, which hosts through
    /// Steam ([`LaunchMode::HostSteam`]). Kept because two terminals on one
    /// machine is the only way co-op gets tested without Steam running: see the
    /// `-Mode coop` playtest scripts in `tools/`.
    Host,
    /// Joins a LAN/dev host at an address. **Development and testing only** —
    /// reached from `--join <addr>`; the menu's only join path is a Steam
    /// lobby. There is deliberately no address-typing screen: an IP is not
    /// something a real player has.
    Join(SocketAddr),
    /// Listen server, reached through a Steam lobby instead of an address.
    HostSteam,
    /// Joins a lab hosted over Steam. Carries the lobby, not the host's
    /// `SteamId` directly, because that is what both ways of getting here —
    /// accepting an overlay invite, or picking a friend from a lobby list —
    /// actually hand back; the host's id is looked up from the lobby once
    /// joined.
    JoinSteam(steam::LobbyId),
}

impl LaunchMode {
    /// What this process is to the session, for naming its logs and playtest
    /// output: "solo", "host" or "client" (over either transport).
    pub fn role(&self) -> &'static str {
        match self {
            Self::Singleplayer => "solo",
            Self::Host | Self::HostSteam => "host",
            Self::Join(_) | Self::JoinSteam(_) => "client",
        }
    }

    /// Reads `--solo`, `--host`, `--join [addr]`, `--host-steam` or Steam's
    /// own `+connect_lobby <id>` from this process's command line.
    ///
    /// `None` means the command line said nothing, which is the signal to show
    /// the menu instead of guessing.
    ///
    /// No `--join-steam` flag of our own: there is no address or code to type
    /// for the Steam path, only a lobby id, which is not something a person
    /// reads out loud the way an IP is — see `steam`'s module doc.
    /// `+connect_lobby` is not that flag under another name; it is Steam
    /// talking to us, never a human.
    pub fn from_args() -> Option<Self> {
        Self::parse_args(std::env::args().skip(1))
    }

    /// The testable half of [`from_args`].
    ///
    /// Split for the same reason [`parse_literal_address`] was split out of
    /// [`parse_address`]: `std::env::args()` is process-global, so anything
    /// that reads it directly cannot be pinned by a test.
    pub fn parse_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let args: Vec<String> = args.into_iter().collect();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--solo" => return Some(LaunchMode::Singleplayer),
                "--host" => return Some(LaunchMode::Host),
                "--host-steam" => return Some(LaunchMode::HostSteam),
                "--join" => {
                    let address = iter
                        .next()
                        .and_then(|value| parse_address(value))
                        .unwrap_or_else(loopback_address);
                    return Some(LaunchMode::Join(address));
                }
                // Steam's argument, not ours — no leading `--`, and never
                // typed by hand. Steam appends this when a friend accepts an
                // overlay invite (or hits Join in the friends list) while the
                // game is *not* already running; when it is running there is
                // no relaunch and `steam::handle_lobby_join_requested` gets a
                // callback instead. Both routes have to exist, or accepting an
                // invite works only when the game happens to be open — which
                // is not something the player is thinking about when they
                // click it.
                "+connect_lobby" => {
                    let Some(lobby) = iter.next().and_then(|value| value.parse::<u64>().ok())
                    else {
                        // Falling through to the menu beats dialling lobby 0.
                        warn!("ignoring a malformed +connect_lobby argument");
                        return None;
                    };
                    return Some(LaunchMode::JoinSteam(steam::LobbyId::from_raw(lobby)));
                }
                _ => {}
            }
        }
        None
    }
}

/// Present when the command line already chose, so the menu is skipped.
///
/// Keeping the flags is what makes testing co-op bearable: two windows from one
/// terminal, no clicking through a menu twice on every rebuild.
#[derive(Resource)]
pub struct LaunchedFromArgs;

/// How fast the simulation clock runs, from `--speed <N>`.
///
/// A development flag for watching NPC behaviour that takes minutes of station
/// time to appear: a medical response and its transport is a ~150s round trip,
/// which is a long time to sit and watch for one data point. Absent means
/// real time, and nothing reads this resource unless the flag was passed.
///
/// This scales `Time<Virtual>`, so it moves *everything* the same way — the
/// same clock the pause menu stops. Frame-rate-dependent code would drift out
/// from under it, but there is none: gameplay reads `delta_secs()`.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SimulationSpeed(pub f32);

/// The fastest the clock may be driven.
///
/// Not a safety rail on the simulation so much as on the *step size*: at very
/// high multipliers a single frame advances far enough that a walker can step
/// past a waypoint or through a body-spacing check, and the bugs that produces
/// are artefacts of the flag rather than of the game.
const MAX_SIMULATION_SPEED: f32 = 10.0;

/// Reads `--speed <N>`, independent of which mode flag was given.
///
/// Deliberately not part of [`LaunchMode::parse_args`]: that returns on the
/// first flag it recognizes, so a speed parsed there would be silently
/// dropped whenever it appeared after `--solo`.
pub fn parse_speed(args: impl IntoIterator<Item = String>) -> Option<f32> {
    let args: Vec<String> = args.into_iter().collect();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg.as_str() != "--speed" {
            continue;
        }
        let Some(value) = iter.next().and_then(|value| value.parse::<f32>().ok()) else {
            warn!("ignoring a malformed --speed argument");
            return None;
        };
        // A zero or negative speed reads as "stop the game", which is what
        // pausing is for and is not something a launch flag should do
        // silently with no overlay on screen to explain it.
        if !value.is_finite() || value <= 0.0 {
            warn!("ignoring a --speed of {value}, which would stop the clock");
            return None;
        }
        if value > MAX_SIMULATION_SPEED {
            warn!("clamping --speed {value} to {MAX_SIMULATION_SPEED}");
        }
        return Some(value.min(MAX_SIMULATION_SPEED));
    }
    None
}

/// Applies whatever the command line asked for, before any plugin builds.
///
/// Also picks the save, because `--host` and `--solo` have no menu to pick one
/// in and would otherwise start a brand new career on every launch. A `--join`
/// or a `+connect_lobby` gets no slot: the guest reads the host's notebook and
/// career.
pub fn apply_command_line(app: &mut App) {
    #[cfg(debug_assertions)]
    if crate::capture::asset_tour::output_directory().is_some() {
        app.insert_resource(LaunchMode::Singleplayer)
            .insert_resource(LaunchedFromArgs)
            .insert_resource(crate::session::SessionKind::Trailer);
        return;
    }
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--trailer") {
        let mode = LaunchMode::from_args().unwrap_or(LaunchMode::Singleplayer);
        app.insert_resource(mode).insert_resource(LaunchedFromArgs);
        if !matches!(mode, LaunchMode::Join(_) | LaunchMode::JoinSteam(_)) {
            app.insert_resource(crate::session::SessionKind::Trailer);
            app.insert_resource(crate::capture::trailer::TrailerSession::default());
        }
        return;
    }
    // Before the mode check: `--speed` is orthogonal to how the session was
    // started, and is just as useful on a run launched through the menu.
    if let Some(speed) = parse_speed(std::env::args().skip(1)) {
        app.insert_resource(SimulationSpeed(speed));
    }
    let Some(mode) = LaunchMode::from_args() else {
        return;
    };
    app.insert_resource(mode).insert_resource(LaunchedFromArgs);
    if !matches!(mode, LaunchMode::Join(_) | LaunchMode::JoinSteam(_)) {
        crate::saves::migrate_legacy_saves();
        app.insert_resource(crate::saves::SaveSlot::default_slot());
    }
}

/// The literal-syntax subset of [`parse_address`]: an IP, or an IP and port.
/// No DNS, so it never blocks — which is why [`parse_address`] tries this
/// first and only falls through to a resolve when the value is not already an
/// address. Kept separate rather than inlined so a caller that must not block
/// has a half it can use on its own.
pub fn parse_literal_address(value: &str) -> Option<SocketAddr> {
    value
        .parse::<SocketAddr>()
        .ok()
        // Bare IP: fall back to the default port rather than refusing.
        .or_else(|| {
            value
                .parse::<IpAddr>()
                .ok()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        })
}

/// Parses what someone reads out loud: an IP, an IP and port, or a hostname.
///
/// Only called once per deliberate action (the Connect click, or
/// `LaunchMode::from_args`) — never per keystroke, since the DNS fallback
/// below blocks. See [`parse_literal_address`] for the cheap subset that is
/// safe to run on every keystroke.
pub fn parse_address(value: &str) -> Option<SocketAddr> {
    parse_literal_address(value)
        // A name, with or without a port. Worth resolving because on a home
        // network the other machine usually has one and its address is a
        // DHCP lease that changes.
        .or_else(|| resolve(value))
        .or_else(|| resolve(&format!("{value}:{DEFAULT_PORT}")))
}

/// First IPv4 address a name resolves to.
///
/// IPv4 only, deliberately: the host binds an IPv4 socket, and netcode will
/// not match a v6 client address against it, which fails as a silent timeout
/// rather than an error.
fn resolve(value: &str) -> Option<SocketAddr> {
    value
        .to_socket_addrs()
        .ok()?
        .find(|address| address.is_ipv4())
}

fn loopback_address() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT)
}

/// The address other machines on this network should dial.
///
/// Found by asking the OS which interface it would route out of. This costs
/// nothing and sends no traffic — connecting a UDP socket only fixes the peer
/// address locally — and it beats enumerating interfaces, which picks the
/// wrong one as soon as there is a VPN or a container bridge in the list.
fn lan_address() -> Option<SocketAddr> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Any routable address will do; nothing is sent to it.
    probe.connect((Ipv4Addr::new(203, 0, 113, 1), 9)).ok()?;
    let address = probe.local_addr().ok()?;
    Some(SocketAddr::new(address.ip(), DEFAULT_PORT))
}

/// Run condition: this process owns the simulation.
///
/// True for singleplayer, and for a host — which is why those two are one code
/// path rather than a special case. False only when launched with `--join`.
///
/// Deliberately taken from the launch mode rather than replicon's
/// `ClientState`. A joining client reads `Disconnected` for the second or two
/// it spends handshaking, and the lab is built on entering `Playing`, so a
/// `ClientState` test loses that race whenever assets finish loading first:
/// the client builds its own glassware and machines, then receives the
/// server's on top of them.
/// Absent resource reads as authority: that is a headless test driving the
/// simulation directly, which is exactly the singleplayer case.
pub fn is_authority(mode: Option<Res<LaunchMode>>) -> bool {
    !matches!(
        mode.as_deref(),
        Some(LaunchMode::Join(_)) | Some(LaunchMode::JoinSteam(_))
    )
}

/// Run condition: this process is opening its lab to others over the
/// direct/LAN transport specifically — `hosting_steam` below is the Steam
/// equivalent, deliberately kept separate so each only ever drives its own
/// transport's startup.
fn hosting(mode: Option<Res<LaunchMode>>) -> bool {
    matches!(mode.as_deref(), Some(LaunchMode::Host))
}

/// Run condition: this process is dialling someone else's lab directly.
fn joining(mode: Option<Res<LaunchMode>>) -> bool {
    matches!(mode.as_deref(), Some(LaunchMode::Join(_)))
}

/// Run condition: this process is opening its lab to others over Steam.
fn hosting_steam(mode: Option<Res<LaunchMode>>) -> bool {
    matches!(mode.as_deref(), Some(LaunchMode::HostSteam))
}

/// Run condition: this process is joining a lab over Steam.
fn joining_steam(mode: Option<Res<LaunchMode>>) -> bool {
    matches!(mode.as_deref(), Some(LaunchMode::JoinSteam(_)))
}

/// Says why nothing happened, for the case `hosting_steam`/`joining_steam`
/// wanted to start a Steam transport but Steam never actually came up (not
/// running, `steam_appid.txt`/App ID mismatch, SDK missing). Without this,
/// `LaunchMode::HostSteam`/`JoinSteam` under a failed Steam init look
/// exactly like every other silent co-op bug this project has hit before:
/// the menu accepts the click, the state moves to `Playing`, and nothing
/// else ever happens.
fn warn_if_steam_unavailable(
    mode: Option<Res<LaunchMode>>,
    client: Option<Res<steam::Client>>,
    mut failed: MessageWriter<ConnectFailed>,
) {
    if client.is_some() {
        return;
    }
    match mode.as_deref() {
        Some(LaunchMode::HostSteam) => {
            error!("Steam is not available, so a Steam lobby cannot be opened. Is Steam running?")
        }
        Some(LaunchMode::JoinSteam(_)) => {
            error!(
                "Steam is not available, so this Steam lobby cannot be joined. Is Steam running?"
            );
            failed.write(ConnectFailed {
                reason: "Steam is not available. Is Steam running?".to_string(),
            });
        }
        _ => {}
    }
}

/// A join attempt that did not end in `ClientState::Connected` — read by
/// `menu` while `AppState::Connecting`. Without this, a failed or timed-out
/// handshake has no way to reach the player: nothing else in this module
/// watches for it, and the client would otherwise sit in `Connecting`
/// forever while the socket quietly keeps retrying underneath.
#[derive(Message, Debug, Clone)]
pub struct ConnectFailed {
    pub reason: String,
}

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        // Only if the command line has not already inserted one: the mode is
        // now a menu decision, and singleplayer is the right thing to assume
        // for anything that never reaches the menu, such as a test.
        //
        // `RepliconRenetPlugins` here is the direct/LAN backend *only*. The
        // Steam backend has its own, identically-named group
        // (`bevy_replicon_renet2::RepliconRenetPlugins`), added by
        // `steam::SteamPlugin` — forgetting it is precisely the bug that let
        // a Steam host open a lobby and then ignore every incoming
        // connection without a word.
        app.init_resource::<LaunchMode>()
            .init_resource::<LocalAccount>()
            .add_plugins((
                RepliconPlugins,
                RepliconRenetPlugins,
                diagnostics::NetDiagnosticsPlugin,
            ))
            .add_client_message::<AccountHello>(Channel::Ordered)
            .add_server_message::<AccountDecision>(Channel::Ordered)
            .add_message::<ConnectFailed>();

        register_replication(app);
        // The mapped co-op messages need Replicon's protocol registry during plugin build.
        app.add_plugins(crate::coop_signals::CoopSignalsPlugin);
        app.add_systems(
            Update,
            (bind_accounts, resync_on_join).chain().run_if(is_authority),
        )
        // Backend-agnostic: whichever group above is live sets
        // `ServerState`, so this line appearing is proof the transport is
        // actually running. Its absence is what a silent host looks like.
        .add_systems(OnEnter(ServerState::Running), announce_serving)
        // Hangs up on the way out to the menu. Paired with
        // `crate::session`, which unwinds everything the session put in
        // the world; this is the half that unwinds what it put on a
        // socket.
        .add_systems(OnExit(AppState::Playing), close_session_transport)
        // A host or singleplayer game owns the simulation immediately —
        // there is nothing to wait for.
        .add_systems(
            OnEnter(AppState::Playing),
            (
                start_hosting.run_if(hosting),
                warn_if_steam_unavailable.run_if(hosting_steam),
            ),
        )
        // A joining process stops here — see `AppState::Connecting`'s doc
        // comment — instead of building the lab and running the full
        // simulation against a socket that may never answer.
        .add_systems(
            OnEnter(AppState::Connecting),
            (
                start_joining.run_if(joining),
                warn_if_steam_unavailable.run_if(joining_steam),
            ),
        )
        // `ClientState::Connected` is produced identically by both
        // transports (see `steam`'s module doc), so one system here
        // covers a LAN join and a Steam join alike.
        .add_systems(
            OnEnter(ClientState::Connected),
            send_account_hello.run_if(in_state(AppState::Connecting)),
        )
        .add_systems(
            Update,
            finish_joining.run_if(in_state(AppState::Connecting)),
        )
        .add_systems(
            OnEnter(ClientState::Disconnected),
            report_join_failure.run_if(in_state(AppState::Connecting).and_then(joining)),
        );
    }
}

/// Starts the game-level half of joining after the transport/protocol handshake.
fn send_account_hello(
    account: Res<LocalAccount>,
    chosen: Option<Res<crate::player::ChosenLook>>,
    mut hello: MessageWriter<AccountHello>,
) {
    hello.write(AccountHello {
        account: account.id,
        look: chosen.and_then(|chosen| chosen.0),
    });
}

/// Accepts identities exactly once and prevents two live connections from
/// claiming the same chemist/account.
fn bind_accounts(
    mut commands: Commands,
    mut hello: MessageReader<FromClient<AccountHello>>,
    clients: Query<
        (
            Entity,
            Option<&ConnectedAccount>,
            Option<&NetworkId>,
            Option<&lobby::PingColor>,
        ),
        With<AuthorizedClient>,
    >,
    mut decisions: MessageWriter<ToClients<AccountDecision>>,
    mut disconnects: MessageWriter<DisconnectRequest>,
    // Absent for a LAN game, a singleplayer save and every existing test,
    // which is exactly the "no cap beyond the transport's own" case.
    settings: Option<Res<lobby::LobbySettings>>,
    mut looks: Option<ResMut<crate::player::PlayerLooks>>,
    (ping_colors, steam_client, hosted): (
        Option<Res<lobby::SessionPingColors>>,
        Option<Res<steam::Client>>,
        Option<Res<steam::HostedLobby>>,
    ),
) {
    if hello.is_empty() {
        return;
    }
    // Commands are deferred, so this frame-local map is deliberately updated
    // as hellos are accepted. Without it, two clients claiming the same ID in
    // the same packet batch would both look unbound to the ECS query.
    let mut bindings: HashMap<Entity, AccountId> = clients
        .iter()
        .filter_map(|(entity, bound, _, _)| bound.map(|bound| (entity, bound.0)))
        .collect();
    let default_colors = lobby::SessionPingColors::default();
    let ping_colors = ping_colors.as_deref().unwrap_or(&default_colors);
    let mut used_colors = vec![ping_colors.host];
    used_colors.extend(
        clients
            .iter()
            .filter_map(|(_, bound, _, color)| bound.and(color.copied())),
    );
    let lobby_members = steam_client
        .as_deref()
        .zip(hosted.as_deref())
        .map(|(steam, hosted)| steam.matchmaking().lobby_members(hosted.0))
        .unwrap_or_default();
    for incoming in hello.read() {
        let ClientId::Client(client) = incoming.client_id else {
            continue;
        };
        let Ok((_, bound, network_id, _)) = clients.get(client) else {
            disconnects.write(DisconnectRequest { client });
            continue;
        };
        let account = incoming.message.account;
        let rejection = if !account.is_valid() {
            Some("the client sent an invalid account identity")
        } else if let Some(bound) = bound
            .map(|bound| bound.0)
            .or(bindings.get(&client).copied())
        {
            if bound == account {
                decisions.write(ToClients {
                    targets: SendTargets::Single(incoming.client_id),
                    message: AccountDecision::Accepted { account },
                });
                continue;
            }
            Some("the connection tried to change account identity")
        } else if bindings
            .iter()
            .any(|(entity, bound)| *entity != client && *bound == account)
        {
            Some("this chemist account is already connected to the lobby")
        } else if settings.as_ref().is_some_and(|settings| {
            // `bindings` counts guests already bound; +1 for the host's own
            // seat, which is never a connection. The transport already caps at
            // `MAX_REMOTE_CLIENTS`, so this only enforces a *narrower* cap the
            // host chose by closing seats — and it enforces it here, on the
            // server, so a hand-built client cannot talk its way past the
            // guest-side check in `steam::poll_lobby_join`.
            !lobby::has_room(bindings.len() + 1, settings.open_slots)
        }) {
            Some("the lobby is full")
        } else {
            None
        };

        if let Some(reason) = rejection {
            warn!("rejecting account handshake from {client:?}: {reason}");
            decisions.write(ToClients {
                targets: SendTargets::Single(incoming.client_id),
                message: AccountDecision::Rejected {
                    reason: reason.to_string(),
                },
            });
            disconnects.write(DisconnectRequest { client });
            continue;
        }

        // Stored before the chemist spawns, so `assign_player_looks` finds it.
        if let (Some(look), Some(looks)) = (incoming.message.look, looks.as_deref_mut()) {
            looks.0.insert(account, look);
        }
        // The Steam backend uses the authenticated Steam ID as the transport ID.
        let steam_member = hosted
            .as_ref()
            .and(network_id)
            .map(|id| bevy_steamworks::SteamId::from_raw(id.get()));
        let ping_color = ping_colors.for_guest(steam_member, &lobby_members, &used_colors);
        used_colors.push(ping_color);
        commands
            .entity(client)
            .insert((ConnectedAccount(account), ping_color));
        bindings.insert(client, account);
        decisions.write(ToClients {
            targets: SendTargets::Single(incoming.client_id),
            message: AccountDecision::Accepted { account },
        });
        info!("bound connection to chemist account {account}");
    }
}

/// The host accepted our persistent identity — only now build the lab.
fn finish_joining(
    account: Res<LocalAccount>,
    mut decisions: MessageReader<AccountDecision>,
    mut failed: MessageWriter<ConnectFailed>,
    mut app_state: ResMut<NextState<AppState>>,
) {
    for decision in decisions.read() {
        match decision {
            AccountDecision::Accepted { account: accepted } if *accepted == account.id => {
                app_state.set(AppState::Playing);
            }
            AccountDecision::Accepted { .. } => {
                failed.write(ConnectFailed {
                    reason: "the host accepted a different account identity".to_string(),
                });
            }
            AccountDecision::Rejected { reason } => {
                failed.write(ConnectFailed {
                    reason: reason.clone(),
                });
            }
        };
    }
}

/// Says out loud that the transport is up and listening.
///
/// Worth a line of its own because the hardest part of every co-op bug this
/// project has hit was a host that printed *nothing*: "lab open" only means
/// a socket was bound or a lobby was created, which both happened perfectly
/// well while the backend that answers connections was missing entirely.
/// `ServerState::Running` is set by whichever backend is actually installed,
/// so this is the line that distinguishes the two.
fn announce_serving() {
    info!("the lab is accepting connections");
}

/// The direct/LAN client's handshake failed or timed out — surfaces it
/// instead of leaving `Connecting` with nothing watching.
///
/// Reads this module's own `RenetClient` specifically: the Steam transport's
/// client is a different type of the same name
/// (`bevy_replicon_renet2::renet2::RenetClient`), so `steam` has its own
/// copy of this system, gated on `joining_steam` instead of `joining` so the
/// two never both fire off the one shared `ClientState` transition.
fn report_join_failure(client: Option<Res<RenetClient>>, mut failed: MessageWriter<ConnectFailed>) {
    let reason = match client.and_then(|client| client.disconnect_reason()) {
        // The ordinary case: the netcode handshake's own ~15s timeout gave
        // up with no reply, which renet reports as a transport-level
        // disconnect rather than anything more specific.
        Some(DisconnectReason::Transport) | None => {
            "could not reach the host — check the address, and that it's \
             still open"
                .to_string()
        }
        Some(reason) => reason.to_string(),
    };
    failed.write(ConnectFailed { reason });
}

/// Drops whatever half-open connection resources exist for `mode`, so a
/// cancelled or failed join attempt does not leave a socket or transport
/// behind for the next one to trip over.
pub fn abandon_connection_attempt(commands: &mut Commands, mode: LaunchMode) {
    match mode {
        LaunchMode::Join(_) => {
            commands.remove_resource::<RenetClient>();
            commands.remove_resource::<NetcodeClientTransport>();
        }
        LaunchMode::JoinSteam(_) => steam::abandon_join(commands),
        _ => {}
    }
}

/// Closes the session's transport on the way out of the lab.
///
/// Quitting to the menu has to hang up as well as tear the world down: a host
/// that kept listening would have guests still connected to a lab that no
/// longer exists, and a client that kept its socket open would be dialled into
/// a session it has left. Either one leaves the *next* launch fighting a
/// half-open connection for a port, and neither says anything about it.
///
/// Singleplayer holds none of these resources, so this is a no-op there.
fn close_session_transport(mut commands: Commands, mode: Option<Res<LaunchMode>>) {
    let Some(mode) = mode else {
        return;
    };
    match *mode {
        LaunchMode::Singleplayer => {}
        LaunchMode::Host => {
            commands.remove_resource::<RenetServer>();
            commands.remove_resource::<NetcodeServerTransport>();
        }
        LaunchMode::Join(_) => {
            commands.remove_resource::<RenetClient>();
            commands.remove_resource::<NetcodeClientTransport>();
        }
        LaunchMode::HostSteam => steam::close_host(&mut commands),
        LaunchMode::JoinSteam(_) => steam::abandon_join(&mut commands),
    }
    // Back to the default the menu chooses from again, so a Steam co-op
    // session followed by a solo one does not run solo through the Steam path.
    commands.insert_resource(LaunchMode::default());
}

/// Pushes the shared resources again whenever a chemist joins.
///
/// `Knowledge`, `Shift` and `RadioLog` are resources, which replicon does not
/// replicate, so each is broadcast as a whole snapshot when it changes. That
/// is right in steady state and wrong at the moment of joining: a client that
/// arrives between two discoveries would keep running on whatever its *own*
/// `save.ron` held until the host next changed something. Two chemists reading
/// different books is the worst kind of this bug, because nothing about it
/// looks broken — the second player simply cannot make a recipe the first one
/// can see, and neither of them can tell why.
///
/// Marking them changed rather than sending directly reuses the existing
/// broadcasts, so there is one place that knows how to serialise each.
fn resync_on_join(
    joined: Query<(), Added<ConnectedAccount>>,
    knowledge: Option<ResMut<crate::knowledge::Knowledge>>,
    shift: Option<ResMut<crate::orders::Shift>>,
    radio: Option<ResMut<crate::radio::RadioLog>>,
) {
    if joined.is_empty() {
        return;
    }
    // `ConnectedAccount` only ever appears on a real server, so singleplayer
    // stays quiet. See `announce_serving` for why the host saying anything at
    // all matters this much.
    info!("a chemist joined the lab");
    // A client can authorise before the lab has finished loading, so none of
    // these are guaranteed to exist yet.
    if let Some(mut knowledge) = knowledge {
        knowledge.set_changed();
    }
    if let Some(mut shift) = shift {
        shift.set_changed();
    }
    if let Some(mut radio) = radio {
        radio.set_changed();
    }
}

/// Declares what crosses the wire.
///
/// Only shared lab state is listed. Anything a client can derive for itself —
/// meshes, materials, HUD, the camera — stays local, because replicating
/// presentation would cost bandwidth to tell a client something it already
/// knows.
fn register_replication(app: &mut App) {
    app.replicate::<Transform>()
        .replicate::<Container>()
        .replicate::<ArmedCharge>()
        .replicate::<HeldBy>()
        .replicate::<crate::containers::LoadedBy>()
        .replicate::<InventorySlot>()
        // Which hand a chemist is working with: the other chemist sees it,
        // and it decides what their own E and Q act on.
        .replicate::<ActiveHand>()
        .replicate::<InSlot>()
        // A delivery window's second tray. Same reasoning as `InSlot`
        // itself: both chemists have to see which beaker is in which slot.
        .replicate::<InSlotB>()
        .replicate::<InSlotC>()
        // What is shut in the locker, and which one. Both ends need it: the
        // guest's copy is what hides a stored beaker and what fills the panel
        // when they open the locker themselves.
        .replicate::<Stored>()
        // Couriers on their way to the mailbox, for the delivery window's list.
        .replicate::<crate::mailbox::Parcel>()
        // A supply intake's lock and department, which both ends' panels draw.
        .replicate::<crate::machines::DonationSealed>()
        .replicate::<crate::machines::DonationSlot>()
        .replicate::<crate::machines::IntakeDepartment>()
        .replicate::<crate::utility_ai::DonationReview>()
        // The Shared Storage lever, whose handle swings on every peer.
        .replicate::<crate::utility_ai::DonationLever>()
        .replicate::<crate::utility_ai::PublicAidStatus>()
        .replicate::<Machine>()
        .replicate::<crate::bench::BenchState>()
        .replicate::<crate::bench::BenchAgitation>()
        .replicate::<crate::bench::InBench>()
        .replicate::<crate::machines::tanks::StockTank>()
        .replicate::<crate::machines::ContainerStock>()
        .replicate::<crate::machines::Filling>()
        .replicate::<Buffer>()
        // Carries an in-hand pour's otherwise non-derivable preparation
        // provenance plus its visible batch clock.
        .replicate::<AgitationRun>()
        // Persists the analyzer's latest yield/purity accounting after the
        // source sample has changed, and gives every peer the same result.
        .replicate::<HplcReport>()
        .replicate::<DispenseAmount>()
        // `Order` used to carry a `Timer`, which is not `Serialize` — that is
        // the whole reason it was never on this list, and a joining client's
        // order queue sat empty. `patience`/`waited` are plain `f32`, so it
        // can finally ride the wire like everything else here.
        .replicate::<Order>()
        .replicate::<crate::order_intake::AwaitingConversation>()
        .replicate::<crate::order_intake::AcceptedOrder>()
        .replicate::<crate::analysis_reports::AnalysisOrder>()
        .replicate::<DevelopmentOrder>()
        // The one bit of the (deliberately server-side) `CrewRoute::phase` a
        // client's order queue HUD needs — see `crew::AtCounter`'s own doc
        // comment. Without this a joining client's queue populated with
        // `Order`/`CrewMember` but could never tell arriving from waiting, and
        // `update_order_queue`'s query for a `CrewRoute` that no client entity
        // ever carries left the whole panel permanently blank.
        .replicate::<AtCounter>()
        // Unlike `IllicitOrder`, a crisis has nothing to hide — see its own
        // doc comment. Replicated so `crisis::pulse_alert_lighting` reads the
        // same "is one active" answer on every peer with no sync message.
        .replicate::<CrisisOrder>()
        // Same reasoning as `CrisisOrder`: a department's countermeasure
        // request is public by design, and both peers need to see the same
        // one open so either chemist can fill it.
        .replicate::<Produce>()
        .replicate::<CrewMember>()
        .replicate::<CrewAppearance>()
        .replicate::<StationResident>()
        // What someone is currently saying out loud. Deciding what gets said
        // is simulation and happens once, on the authority, so both chemists
        // hear the same station — the same reason radio chatter is written
        // server-side. Note this component is inserted once and removed once,
        // never ticked: its countdown lives in an unreplicated `SpeechTimer`
        // so a line does not re-send its own string every frame it is up.
        .replicate::<Speech>()
        .replicate::<PersonalFavor>()
        // Qualitative relationship state and lines already heard are public
        // presentation. The authority-only SocialState still carries every
        // secret assignment and exact impression, and is not registered.
        .replicate::<PublicRelationship>()
        .replicate::<ConversationHistory>()
        .replicate::<SocialParcel>()
        .replicate::<EvidenceItem>()
        .replicate::<EvidenceLockbox>()
        // What is written on a bottle. The entire point is that *other*
        // people read it, so a label only the host could see would deceive
        // nobody — and it is what a guest's own Security sweep and delivery
        // prompt read too.
        .replicate::<crate::labels::Label>()
        // Interaction labels are gameplay affordances, not decoration: a
        // guest cannot hand over an order or evacuate an incapacitated
        // resident if their focus ray is unable to recognise that entity as
        // usable. Evacuation's marker selects the dedicated request path.
        .replicate::<Interactable>()
        .replicate::<NeedsMedicalEvacuation>()
        // The marker itself, so a client can tell a chemist from any other
        // replicated entity and give them a body to look at.
        .replicate::<Player>()
        // Stable player identity is public lobby state. It is how reconnects
        // and world saves find the right body without relying on join order.
        .replicate::<PlayerAccount>()
        // What the chamber is set to. Without this the second chemist to walk
        // up cannot see it is running and cooks the batch.
        .replicate::<Thermostat>()
        // Whether the chamber is currently running hot off a spent Overclock
        // charge — both chemists need to see this, not just whoever applied it.
        .replicate::<Overclocked>()
        // Whether a door is open. `door::decide_door_state` is the only
        // writer; every peer's leaves, `Solid` and `WalkableAreas` bridge
        // follow this one bool.
        .replicate::<Door>()
        .replicate::<Corroded>()
        // Clouds are entities, so replication carries them and no snapshot
        // message is needed — which is exactly why they are entities.
        .replicate::<SmokeCloud>()
        .replicate::<SmokePayload>()
        .replicate::<SmokeOwner>()
        .replicate::<ActiveHazard>()
        // Floor chemistry is shared state: composition, reach, remaining
        // lifetime, attribution and ignition must agree for every player.
        .replicate::<ChemicalPuddle>()
        // What a spray left on somebody, so every peer sees them drip.
        .replicate::<crate::chem_world::ChemicalCoat>()
        // A chemist's condition is shared lab state too: the whole point of
        // the second pair of hands is being able to see that the first pair is
        // in trouble.
        .replicate::<Body>()
        .replicate::<crate::body::MedbayRetrieval>()
        .replicate::<Bloodstream>()
        // Debug character-lab identity. Release builds never spawn one, but
        // keeping the schema identical means a debug host and its debug guest
        // both construct the imported visual around the same body state.
        .replicate::<TestSubject>()
        .replicate::<LocomotionPreview>()
        // Rogue Security's reward — a pickable prop, shared lab state like
        // any other, so both peers see it appear on the counter.
        .replicate::<Deterrent>()
        // Tech Lindqvist's overclock tool — same reasoning as `Deterrent`.
        .replicate::<Overclock>()
        // A bought wrench or baton — same reasoning as `Deterrent`.
        .replicate::<crate::combat::MeleeWeapon>()
        // The replacement Spy's public projection: fixtures, the loose
        // cartridge, and whether the operative is visibly carrying it. The
        // operation itself (`spy::SpyState`) never leaves the host.
        .replicate::<crate::spy::SpyDevice>()
        .replicate::<crate::blob::BlobSite>()
        .replicate::<crate::rogue_ai::AiDevice>()
        .replicate::<crate::rogue_ai::AiWarning>()
        .replicate::<crate::rogue_ai::AiRequestCard>()
        .replicate::<crate::rogue_ai::DuctValve>()
        .replicate::<crate::air::Coughing>()
        .replicate::<crate::air::filters::Scrubber>()
        .replicate::<crate::spy::AssayCartridge>()
        // The Changeling's public projection. Who the courier really is, and
        // what it plans, stay in `changeling::ChangelingState` on the host.
        .replicate::<crate::changeling::ChangelingForm>()
        .replicate::<crate::changeling::ChangelingTissue>()
        .replicate::<crate::changeling::TissueScrap>()
        .replicate::<crate::changeling::ChangelingLead>()
        .replicate::<crate::changeling::ContainmentCase>()
        .replicate::<crate::spy::CarriesCartridge>()
        // The Spy's public case line, on the locker. Discovered facts only.
        .replicate::<crate::spy::SpyLead>()
        // The showdown, both forms. A breach needs its own marker because it
        // is not crew and `dress_crew` cannot draw it; the assailant needs one
        // so a guest is not watching an ordinary-looking crew member walk
        // through the lab taking chemical damage for no visible reason.
        .replicate::<Breach>()
        .replicate::<Assailant>()
        // A ritual manifestation's own data — `index`/`name`/`clue`/
        // `treatment`/`amount`. The entity itself already replicates (it is
        // spawned `Replicated`), but without this line a joining guest never
        // received the component, leaving them an unlabeled interactable
        // with nothing to read or reason about. A pre-existing gap, fixed
        // alongside the Cultist work below since the same audit found it.
        .replicate::<RitualAnchor>()
        .replicate::<RitualFocus>()
        .replicate::<crate::cult::presentation::RitualPresentation>()
        .replicate::<CultVisual>()
        .replicate::<crate::cult::aftermath::CultResidue>()
        .replicate::<CultHerald>()
        // Same reasoning as `Assailant`: without this a guest watches an
        // ordinary-looking crew member idle in the chapel or take chemical
        // damage for no visible reason.
        .replicate::<Cultist>()
        // Only the visible rungs. Who is secretly on which side stays on the
        // authority, in `allegiance::AllegianceLedger`.
        .replicate::<crate::allegiance::Vested>();
}

fn start_hosting(mut commands: Commands, channels: Res<RepliconChannels>) {
    // Bind every interface, not loopback. Binding 127.0.0.1 accepts a second
    // window on this machine and nothing else on the network, which is the
    // failure that looks exactly like a firewall problem.
    let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT);
    let Ok(socket) = UdpSocket::bind(bind) else {
        error!("could not bind {bind}; staying singleplayer");
        return;
    };
    let Ok(since_epoch) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
        return;
    };

    // Netcode matches the address the client dialled against this list, so
    // both routes to this host have to be on it: the LAN address for the
    // other machine, loopback for a second window here.
    let lan = lan_address();
    let mut public = Vec::new();
    public.extend(lan);
    public.push(loopback_address());

    let server = RenetServer::new(ConnectionConfig {
        server_channels_config: channels.server_configs(),
        client_channels_config: channels.client_configs(),
        ..Default::default()
    });
    let config = ServerConfig {
        current_time: since_epoch,
        // The host is the first chemist; three remote clients make the
        // supported four-person lab.
        max_clients: MAX_REMOTE_CLIENTS,
        protocol_id: PROTOCOL_ID,
        public_addresses: public,
        authentication: ServerAuthentication::Unsecure,
    };
    let Ok(transport) = NetcodeServerTransport::new(config, socket) else {
        error!("could not start the netcode transport");
        return;
    };

    commands.insert_resource(server);
    commands.insert_resource(transport);

    match lan {
        Some(address) => info!("lab open — the other chemist runs: chemgame --join {address}"),
        // Not fatal: a second window on this machine still works, and this is
        // the normal reading when there is no network at all.
        None => warn!(
            "lab open on {DEFAULT_PORT}, but no network address was found — \
             only this machine can join, via --join 127.0.0.1:{DEFAULT_PORT}"
        ),
    }
}

fn start_joining(
    mut commands: Commands,
    channels: Res<RepliconChannels>,
    mode: Res<LaunchMode>,
    mut failed: MessageWriter<ConnectFailed>,
) {
    let LaunchMode::Join(address) = *mode else {
        return;
    };
    let Ok(since_epoch) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
        failed.write(ConnectFailed {
            reason: "the system clock is set before 1970".to_string(),
        });
        return;
    };

    let client = RenetClient::new(ConnectionConfig {
        server_channels_config: channels.server_configs(),
        client_channels_config: channels.client_configs(),
        ..Default::default()
    });
    // Any local port will do; the id only needs to be unique per connection.
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        error!("could not open a local socket to join {address}");
        failed.write(ConnectFailed {
            reason: "could not open a local network socket".to_string(),
        });
        return;
    };
    let authentication = ClientAuthentication::Unsecure {
        client_id: since_epoch.as_millis() as u64,
        protocol_id: PROTOCOL_ID,
        server_addr: address,
        user_data: None,
    };
    let Ok(transport) = NetcodeClientTransport::new(since_epoch, authentication, socket) else {
        error!("could not reach {address}");
        failed.write(ConnectFailed {
            reason: format!("could not reach {address}"),
        });
        return;
    };

    commands.insert_resource(client);
    commands.insert_resource(transport);
    info!("joining the lab at {address}");
}

#[cfg(test)]
mod tests {
    use bevy::state::app::StatesPlugin;
    use bevy_replicon::test_app::ServerTestAppExt;
    use chem_sim::{Solution, Units};

    use super::*;
    use crate::containers::ContainerKind;

    #[test]
    fn networking_startup_registers_the_coop_ping_messages() {
        use crate::coop_signals::PingRequested;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin))
            .init_state::<AppState>()
            .add_plugins(NetPlugin);
        app.finish();

        assert!(app.world().contains_resource::<Messages<PingRequested>>());
        assert!(app.world().contains_resource::<Messages<FromClient<PingRequested>>>());
    }

    #[test]
    fn guest_ping_colors_follow_their_steam_lobby_choices_through_account_binding() {
        use bevy_replicon::shared::backend::connected_client::NetworkIdMap;
        use bevy_steamworks::SteamId;
        use lobby::PingColor::{Blue, Green, Yellow};

        let host = SteamId::from_raw(1);
        let first = SteamId::from_raw(2);
        let second = SteamId::from_raw(3);
        let choices = lobby::LobbyPingColors::resolve(
            vec![
                (host, Some(Yellow)),
                (first, Some(Blue)),
                (second, Some(Green)),
            ],
            host,
        );
        let mut app = App::new();
        app.init_resource::<NetworkIdMap>()
            .insert_resource(steam::HostedLobby(steam::LobbyId::from_raw(1)))
            .insert_resource(lobby::SessionPingColors::from_lobby(choices, host))
            .add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            .add_systems(Update, bind_accounts);

        let mut joined = Vec::new();
        for (member, color) in [(second, Green), (first, Blue)] {
            let client = app
                .world_mut()
                .spawn((AuthorizedClient, NetworkId::new(member.raw())))
                .id();
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Client(client),
                message: AccountHello {
                    account: AccountId::from_bytes([member.raw() as u8; 16]),
                    look: None,
                },
            });
            joined.push((client, color));
        }
        app.update();
        for (client, color) in joined {
            assert_eq!(app.world().get::<lobby::PingColor>(client), Some(&color));
        }
    }

    /// Two apps wired together in memory, with no sockets and no renderer.
    ///
    /// `dress` decides whether each end can also *build* what it is sent.
    /// Plugins have to go on before `finish`, which is why this is one builder
    /// rather than a pair that gets extended afterwards.
    fn connected_pair_inner(dress: bool) -> (App, App) {
        let mut server = App::new();
        let mut client = App::new();
        for app in [&mut server, &mut client] {
            app.add_plugins((
                MinimalPlugins,
                StatesPlugin,
                RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
            ));
            register_replication(app);
            app.add_mapped_client_message::<crate::order_intake::OpenOrderConversation>(
                Channel::Ordered,
            )
            .add_mapped_client_message::<crate::order_intake::AcceptOrder>(Channel::Ordered)
            .add_mapped_server_message::<crate::order_intake::OrderConversationOpened>(
                Channel::Ordered,
            );
            if dress {
                app.add_plugins(AssetPlugin::default())
                    .init_asset::<Mesh>()
                    .init_asset::<Image>()
                    .init_asset::<StandardMaterial>()
                    .init_asset::<WorldAsset>()
                    .init_asset::<bevy::gltf::Gltf>()
                    .init_asset::<AnimationClip>()
                    .init_asset::<AnimationGraph>()
                    .add_systems(
                        Startup,
                        (
                            crate::lab::load_machine_assets,
                            crate::containers::load_container_assets,
                            crate::player::load_chemist_assets,
                        ),
                    )
                    .add_systems(
                        Update,
                        (
                            crate::lab::dress_machines,
                            crate::containers::dress_containers,
                            crate::player::dress_chemists,
                            crate::social::dress_social_parcels,
                        ),
                    );
            }
            app.finish();
        }
        server.connect_client(&mut client);
        (server, client)
    }

    fn connected_pair() -> (App, App) {
        connected_pair_inner(false)
    }

    #[test]
    fn recipe_mastery_reaches_connected_and_late_joining_guests() {
        use crate::chem_data::ChemDb;
        use crate::knowledge::{mastery::Contribution, Knowledge, KnowledgePlugin};
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let make_peer = |mode| {
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                StatesPlugin,
                RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
                KnowledgePlugin,
            ))
            .insert_state(AppState::Playing)
            .insert_resource(mode)
            .insert_resource(ChemDb(data.clone()))
            .init_resource::<crate::radio::RadioLog>()
            .add_message::<crate::machines::ReactionsFired>();
            if mode == LaunchMode::Host {
                app.add_systems(Update, resync_on_join);
            }
            app.finish();
            app
        };
        let mut server = make_peer(LaunchMode::Host);
        let mode = LaunchMode::Join("127.0.0.1:0".parse().unwrap());
        let mut guest = make_peer(mode);
        server.connect_client(&mut guest);
        settle(&mut server, &mut guest);

        let bicaridine = data.reagent("bicaridine");
        {
            let mut knowledge = server.world_mut().resource_mut::<Knowledge>();
            knowledge.learn(data.reactions.find("bicaridine").unwrap().id);
            knowledge.mastery.made_recipes.insert("bicaridine".into());
            knowledge.mastery.made_recipes.insert("inaprovaline".into());
            knowledge.credit_mastery(&data, [bicaridine], Contribution::Order);
        }
        settle(&mut server, &mut guest);
        assert_eq!(
            guest
                .world()
                .resource::<Knowledge>()
                .mastery
                .progress("bicaridine"),
            20
        );
        assert!(!guest
            .world()
            .resource::<Knowledge>()
            .is_reagent_unlocked(&data, bicaridine));

        for _ in 0..4 {
            server
                .world_mut()
                .resource_mut::<Knowledge>()
                .credit_mastery(&data, [bicaridine], Contribution::Order);
        }
        settle(&mut server, &mut guest);
        assert!(guest
            .world()
            .resource::<Knowledge>()
            .is_reagent_unlocked(&data, bicaridine));

        let mut late = make_peer(mode);
        server.connect_client(&mut late);
        let connection = **late
            .world()
            .resource::<bevy_replicon::test_app::TestClientEntity>();
        server
            .world_mut()
            .entity_mut(connection)
            .insert(ConnectedAccount(AccountId::from_bytes([19; 16])));
        settle(&mut server, &mut late);
        let synced = late.world().resource::<Knowledge>();
        assert_eq!(
            synced.mastery,
            server.world().resource::<Knowledge>().mastery
        );
        assert!(synced.is_reagent_unlocked(&data, bicaridine));
    }

    #[test]
    fn medbay_countdown_and_recovery_reach_the_remote_player() {
        use crate::body::MedbayRetrieval;
        let (mut server, mut client) = connected_pair();
        let player = server
            .world_mut()
            .spawn((
                Replicated,
                Player,
                Body(chem_sim::Vitals {
                    collapsed: true,
                    ..default()
                }),
                Transform::default(),
                MedbayRetrieval(5.0),
            ))
            .id();
        settle(&mut server, &mut client);
        let remote = client
            .world_mut()
            .query_filtered::<Entity, With<Player>>()
            .single(client.world())
            .unwrap();
        assert_eq!(
            client.world().get::<MedbayRetrieval>(remote).unwrap().0,
            5.0
        );
        server
            .world_mut()
            .get_mut::<MedbayRetrieval>(player)
            .unwrap()
            .0 = 2.0;
        settle(&mut server, &mut client);
        assert_eq!(
            client.world().get::<MedbayRetrieval>(remote).unwrap().0,
            2.0
        );
        let recovered = crate::lab::MEDBAY_DROP.with_y(crate::player::EYE_HEIGHT);
        server
            .world_mut()
            .entity_mut(player)
            .insert((Body::default(), Transform::from_translation(recovered)))
            .remove::<MedbayRetrieval>();
        settle(&mut server, &mut client);
        assert!(client.world().get::<MedbayRetrieval>(remote).is_none());
        assert!(!client.world().get::<Body>(remote).unwrap().0.collapsed);
        assert_eq!(
            client.world().get::<Transform>(remote).unwrap().translation,
            recovered
        );
    }

    #[test]
    fn a_guest_gets_the_accepted_analysis_sample_and_confirmed_return() {
        use crate::analysis_reports::{AnalysisOrder, SampleId};
        let (mut server, mut client) = connected_pair();
        let officer = server
            .world_mut()
            .spawn((
                Replicated,
                AnalysisOrder {
                    sequence: 23,
                    sample: SampleId(71),
                    returned: false,
                },
            ))
            .id();
        settle(&mut server, &mut client);
        let remote = client.world_mut().query_filtered::<Entity, With<AnalysisOrder>>()
            .single(client.world()).unwrap();
        let live = client.world().get::<AnalysisOrder>(remote).unwrap();
        assert_eq!((live.sequence, live.sample), (23, SampleId(71)));
        assert!(!live.returned);
        server.world_mut().get_mut::<AnalysisOrder>(officer).unwrap().returned = true;
        settle(&mut server, &mut client);
        assert!(client.world().get::<AnalysisOrder>(remote).unwrap().returned);
    }

    #[test]
    fn conversation_payload_is_private_until_talk_and_acceptance_reaches_late_joiners() {
        use crate::order_intake::{
            AcceptOrder, AcceptedOrder, AwaitingConversation, GreetingKind, IntakeState,
            OpenOrderConversation, OrderConversationOpened, PendingOrder, RequestContext,
            RequestSource,
        };
        #[derive(Resource, Default)]
        struct Heard(Vec<OrderConversationOpened>);
        let (mut server, mut client) = connected_pair();
        server
            .init_resource::<IntakeState>()
            .init_resource::<crate::orders::Shift>()
            .insert_resource(crate::chem_data::ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_systems(
                Update,
                (
                    crate::order_intake::open_conversations,
                    crate::order_intake::accept_orders,
                )
                    .chain(),
            );
        client.init_resource::<Heard>().add_systems(
            Update,
            |mut messages: MessageReader<OrderConversationOpened>, mut heard: ResMut<Heard>| {
                heard.0.extend(messages.read().cloned());
            },
        );
        let connection = **client
            .world()
            .resource::<bevy_replicon::test_app::TestClientEntity>();
        server.world_mut().spawn((
            crate::player::Chemist {
                client: ClientId::Client(connection),
            },
            Transform::from_xyz(0.0, 0.93, 0.0),
            Body::default(),
            Bloodstream::default(),
        ));
        let order = Order {
            reagent: chem_sim::ReagentId(0),
            specific: true,
            minimum_purity: 0.0,
            amount: Units::whole(20),
            plea: "Private campaign request details".into(),
            patience: 180.0,
            waited: 0.0,
            remedy: None,
            preferred_form: None,
        };
        let npc = server
            .world_mut()
            .spawn((
                Replicated,
                CrewMember {
                    name: "Undercover visitor".into(),
                    role: "Service".into(),
                },
                Transform::from_xyz(1.0, 0.93, 0.0),
                PendingOrder::new(
                    order.clone(),
                    RequestContext {
                        id: 81,
                        source: RequestSource::Antagonist,
                        campaign: Some(crate::arc::CampaignId(12)),
                        greeting: GreetingKind::Campaign,
                        step: None,
                    },
                ),
                AwaitingConversation {
                    id: 81,
                    arrived: true,
                },
            ))
            .id();
        settle(&mut server, &mut client);
        let guest_npc = client
            .world_mut()
            .query_filtered::<Entity, With<AwaitingConversation>>()
            .single(client.world())
            .unwrap();
        assert!(client.world().get::<PendingOrder>(guest_npc).is_none());
        assert!(client.world().get::<Order>(guest_npc).is_none());
        client.world_mut().write_message(OpenOrderConversation {
            target: guest_npc,
            id: 81,
        });
        settle(&mut server, &mut client);
        settle(&mut server, &mut client);
        let heard = &client.world().resource::<Heard>().0;
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].explanation, order.plea);
        assert!(server.world().get::<Order>(npc).is_none());
        client.world_mut().write_message(AcceptOrder {
            target: guest_npc,
            id: 81,
        });
        settle(&mut server, &mut client);
        settle(&mut server, &mut client);
        assert_eq!(
            client.world().get::<Order>(guest_npc).unwrap().plea,
            order.plea
        );
        assert!(client
            .world()
            .get::<AwaitingConversation>(guest_npc)
            .is_none());
        assert!(server.world().get::<AcceptedOrder>(npc).is_some());
        // A fresh peer learns both shared states, without hearing the accepted request again.
        server.world_mut().spawn((
            Replicated,
            CrewMember {
                name: "Next visitor".into(),
                role: "Medical".into(),
            },
            AwaitingConversation {
                id: 82,
                arrived: false,
            },
        ));
        let mut late = App::new();
        late.add_plugins((
            MinimalPlugins,
            StatesPlugin,
            RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
        ));
        register_replication(&mut late);
        late.add_mapped_client_message::<OpenOrderConversation>(Channel::Ordered)
            .add_mapped_client_message::<AcceptOrder>(Channel::Ordered)
            .add_mapped_server_message::<OrderConversationOpened>(Channel::Ordered);
        late.finish();
        server.connect_client(&mut late);
        settle(&mut server, &mut late);
        assert_eq!(
            late.world_mut()
                .query::<&Order>()
                .iter(late.world())
                .count(),
            1
        );
        assert_eq!(
            late.world_mut()
                .query::<&AwaitingConversation>()
                .iter(late.world())
                .count(),
            1
        );
        assert_eq!(
            late.world_mut()
                .query::<&PendingOrder>()
                .iter(late.world())
                .count(),
            0
        );
    }

    /// A pair where each end can build what it is sent.
    ///
    /// This is the two-windows check made automatic: the server spawns lab
    /// state carrying no presentation at all, and the client has to arrive at
    /// a room it can see and use from the replicated components alone.
    fn connected_pair_with_visuals() -> (App, App) {
        connected_pair_inner(true)
    }

    /// Runs enough frames for a spawn to reach the client and be built out.
    fn settle(server: &mut App, client: &mut App) {
        for _ in 0..3 {
            server.update();
            server.exchange_with_client(client);
            client.update();
        }
    }

    #[test]
    fn a_joining_client_ends_up_with_a_lab_it_can_see_and_use() {
        // The bug this pins is the one that made co-op look finished and play
        // as an empty room: everything the server spawned got its mesh at
        // spawn time, and meshes do not replicate. The client connected fine,
        // was assigned a chemist, and stood in a lab with no machines, no
        // glassware and nobody else in it.
        let (mut server, mut client) = connected_pair_with_visuals();

        let machine = server
            .world_mut()
            .spawn((
                Replicated,
                Machine::new(crate::machines::MachineKind::ChemMaster5000),
            ))
            .id();
        let beaker = server
            .world_mut()
            .spawn((Replicated, Container::new(ContainerKind::LargeBeaker)))
            .id();
        let chemist = server
            .world_mut()
            .spawn((
                Replicated,
                Player,
                CrewAppearance::default(),
                Transform::default(),
            ))
            .id();

        settle(&mut server, &mut client);

        // Each has to be found by what it *is*, because the client's entity
        // ids are its own.
        let mut machines = client.world_mut().query_filtered::<Entity, With<Machine>>();
        let machines: Vec<Entity> = machines.iter(client.world()).collect();
        assert_eq!(
            machines.len(),
            1,
            "the ChemMaster 5000 must arrive: {machine} on the server"
        );
        assert!(
            client
                .world()
                .get::<Children>(machines[0])
                .is_some_and(|children| children
                    .iter()
                    .any(|child| client.world().get::<WorldAssetRoot>(child).is_some())),
            "the replicated ChemMaster 5000 must receive its authored GLB visual",
        );

        let mut beakers = client
            .world_mut()
            .query::<(&crate::containers::ContainerVisual, &WorldAssetRoot)>();
        let dressed: Vec<_> = beakers
            .iter(client.world())
            .map(|(visual, _)| visual.0)
            .collect();
        assert_eq!(
            dressed.len(),
            1,
            "the beaker must arrive and be built: {beaker} on the server"
        );
        assert!(client.world().get::<Container>(dressed[0]).is_some());

        let mut chemists = client.world_mut().query::<(&Player, &Visibility)>();
        assert_eq!(
            chemists.iter(client.world()).count(),
            1,
            "the other chemist must arrive and be drawable: {chemist} on the server"
        );

        let mut parts = client.world_mut().query::<&crate::player::ChemistBody>();
        assert_eq!(
            parts.iter(client.world()).count(),
            1,
            "the other chemist needs one imported character visual"
        );
    }

    #[test]
    fn a_beakers_contents_survive_the_wire() {
        // The real risk in replicating chemistry is the solution itself:
        // fixed-point quantities, interned reagent ids and capacity all have
        // to arrive intact, or the two chemists are dosing off different
        // numbers without either of them knowing.
        let (mut server, mut client) = connected_pair();

        let mut solution = Solution::new(Units::whole(100));
        let _ = solution.add(chem_sim::ReagentId(3), Units::from_f64(15.25));
        let _ = solution.add(chem_sim::ReagentId(7), Units::whole(30));
        server.world_mut().spawn((
            Replicated,
            Container {
                kind: ContainerKind::LargeBeaker,
                solution: solution.clone(),
            },
        ));

        server.update();
        server.exchange_with_client(&mut client);
        client.update();
        server.exchange_with_client(&mut client);
        client.update();

        let mut query = client.world_mut().query::<&Container>();
        let received: Vec<&Container> = query.iter(client.world()).collect();
        assert_eq!(received.len(), 1, "client should see the beaker");

        let received = received[0];
        assert_eq!(received.kind, ContainerKind::LargeBeaker);
        assert_eq!(
            received.solution, solution,
            "contents must arrive exactly; fixed-point quantities make this checkable"
        );
        assert_eq!(
            received.solution.volume_of(chem_sim::ReagentId(3)),
            Units::from_f64(15.25),
            "fractional units must not be rounded in transit"
        );
    }

    #[test]
    fn parcel_wire_shape_exposes_the_envelope_but_not_its_secret_payload() {
        let (mut server, mut client) = connected_pair();
        server.world_mut().spawn((
            Replicated,
            SocialParcel {
                recipient: crate::social::BEX.into(),
                priority: true,
                seal: crate::social::ParcelSeal::Sealed,
            },
            crate::social::ParcelPayload {
                incident_id: 91,
                sender: crate::social::SATO.into(),
                evidence_for: Some(crate::social::SATO.into()),
                reagent: Some("space_drugs".into()),
            },
        ));

        settle(&mut server, &mut client);

        let mut parcels = client
            .world_mut()
            .query::<(&SocialParcel, Option<&crate::social::ParcelPayload>)>();
        let received: Vec<_> = parcels.iter(client.world()).collect();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0.recipient, crate::social::BEX);
        assert!(received[0].0.priority);
        assert_eq!(received[0].0.seal, crate::social::ParcelSeal::Sealed);
        assert!(
            received[0].1.is_none(),
            "payload, evidence grading, incident identity, and sender must remain authority-only"
        );
    }

    #[test]
    fn the_shared_save_transcript_is_available_to_every_peer_without_secret_state() {
        let (mut server, mut client) = connected_pair();
        let relationship = PublicRelationship {
            tier: crate::social::RelationshipTier::Trusted,
            last_outcome: crate::social::FavorOutcome::Helped,
            personal_history: crate::social::PersonalHistory::InProgress,
        };
        let history = ConversationHistory {
            lines: vec![crate::social::DialogueLine {
                speaker: crate::social::OKONKWO.into(),
                text: "Both chemists should remember this line.".into(),
                station_age_seconds: Some(90_061),
            }],
        };
        server.world_mut().spawn((
            Replicated,
            CrewMember {
                name: crate::social::OKONKWO.into(),
                role: "Medical".into(),
            },
            relationship.clone(),
            history.clone(),
        ));

        settle(&mut server, &mut client);

        let mut visible = client
            .world_mut()
            .query::<(&PublicRelationship, &ConversationHistory)>();
        let received: Vec<_> = visible.iter(client.world()).collect();
        assert_eq!(received, vec![(&relationship, &history)]);
        assert_eq!(received[0].1.lines.len(), 1);
        assert_eq!(received[0].1.lines[0].speaker, crate::social::OKONKWO);
    }

    #[test]
    fn a_guest_builds_a_visible_interactable_parcel_from_public_state() {
        let (mut server, mut client) = connected_pair_with_visuals();
        server.world_mut().spawn((
            Replicated,
            Transform::from_xyz(1.0, 1.0, 1.0),
            SocialParcel {
                recipient: crate::social::BEX.into(),
                priority: true,
                seal: crate::social::ParcelSeal::Sealed,
            },
            crate::social::ParcelPayload {
                incident_id: 92,
                sender: crate::social::SATO.into(),
                evidence_for: Some(crate::social::SATO.into()),
                reagent: Some("space_drugs".into()),
            },
        ));

        settle(&mut server, &mut client);

        let mut visible = client
            .world_mut()
            .query::<(&SocialParcel, &WorldAssetRoot, &Interactable)>();
        let received: Vec<_> = visible.iter(client.world()).collect();
        assert_eq!(received.len(), 1);
        assert!(received[0].2.label.contains(crate::social::BEX));
        assert!(received[0].2.label.contains("seal intact"));
    }

    /// Both a hand and a pack cell have to survive the wire, and the pack
    /// cell has to arrive as a pack cell — a `CarrySlot` that decayed to the
    /// wrong variant would put a private item into a visible hand on the
    /// other client.
    #[test]
    fn inventory_cells_replicate_with_mapped_ownership() {
        let (mut server, mut client) = connected_pair();
        let owner = server.world_mut().spawn(Replicated).id();
        server.world_mut().spawn((
            Replicated,
            Container::new(ContainerKind::SmokeProjector),
            InventorySlot {
                owner,
                slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Left),
            },
            HeldBy(owner),
        ));
        server.world_mut().spawn((
            Replicated,
            Container::new(ContainerKind::Pill),
            InventorySlot {
                owner,
                slot: crate::containers::CarrySlot::Pack(2),
            },
        ));

        settle(&mut server, &mut client);

        let mut items = client
            .world_mut()
            .query::<(&InventorySlot, &Container, Option<&HeldBy>)>();
        let mut seen: Vec<_> = items
            .iter(client.world())
            .map(|(entry, container, held)| {
                (entry.owner, entry.slot, container.kind, held.map(|h| h.0))
            })
            .collect();
        seen.sort_by_key(|(_, slot, ..)| format!("{slot:?}"));
        assert_eq!(seen.len(), 2);

        let mapped_owner = seen[0].0;
        assert_eq!(
            seen[0],
            (
                mapped_owner,
                crate::containers::CarrySlot::Hand(crate::containers::Hand::Left),
                ContainerKind::SmokeProjector,
                Some(mapped_owner),
            )
        );
        assert_eq!(
            seen[1],
            (
                mapped_owner,
                crate::containers::CarrySlot::Pack(2),
                ContainerKind::Pill,
                None,
            ),
            "a stowed item arrives stowed, and is not in a hand"
        );
    }

    #[test]
    fn tertiary_delivery_slot_replicates_with_its_mapped_machine() {
        let (mut server, mut client) = connected_pair();
        let window = server
            .world_mut()
            .spawn((
                Replicated,
                Machine::new(crate::machines::MachineKind::DeliveryWindow),
            ))
            .id();
        server.world_mut().spawn((
            Replicated,
            Container::new(ContainerKind::LargeBeaker),
            InSlotC(window),
        ));

        settle(&mut server, &mut client);

        let mapped_window = client
            .world_mut()
            .query_filtered::<Entity, With<Machine>>()
            .single(client.world())
            .unwrap();
        let slot = client
            .world_mut()
            .query::<&InSlotC>()
            .single(client.world())
            .unwrap();
        assert_eq!(slot.0, mapped_window);
    }

    #[test]
    fn remote_clients_receive_order_and_medical_evacuation_prompts() {
        let (mut server, mut client) = connected_pair();

        server.world_mut().spawn((
            Replicated,
            CrewMember {
                name: "Order Patient".into(),
                role: "Medical".into(),
            },
            Interactable::new("Order Patient — hand over 5u Bicaridine"),
        ));
        server.world_mut().spawn((
            Replicated,
            CrewMember {
                name: "Down Patient".into(),
                role: "Engineering".into(),
            },
            Interactable::new("Evacuate Down Patient to Medical"),
            NeedsMedicalEvacuation,
        ));

        settle(&mut server, &mut client);

        let mut prompts = client.world_mut().query::<&Interactable>();
        let labels: Vec<&str> = prompts
            .iter(client.world())
            .map(|prompt| prompt.label.as_str())
            .collect();
        assert!(labels.contains(&"Order Patient — hand over 5u Bicaridine"));
        assert!(labels.contains(&"Evacuate Down Patient to Medical"));

        let mut evacuation = client
            .world_mut()
            .query_filtered::<&Interactable, With<NeedsMedicalEvacuation>>();
        assert_eq!(
            evacuation.single(client.world()).unwrap().label,
            "Evacuate Down Patient to Medical",
            "the remote input router needs both the visible prompt and its dedicated action marker",
        );
    }

    #[test]
    fn the_stock_review_and_shelf_amounts_replicate_with_the_bottle() {
        use crate::orders::{Department, Remedy};
        use crate::utility_ai::{BottleReview, DonationReview, PublicAidStatus, StockReading};
        let (mut server, mut client) = connected_pair();
        let bottle = server
            .world_mut()
            .spawn((
                Replicated,
                Container::new(ContainerKind::Bottle),
                crate::machines::DonationSlot(2),
            ))
            .id();
        server.world_mut().spawn((
            Replicated,
            DonationReview {
                revision: 37,
                pending: false,
                bottles: vec![BottleReview {
                    bottle,
                    take: Units::whole(5),
                    keep: Units::whole(7),
                    problem: None,
                }],
            },
        ));
        server.world_mut().spawn((
            Replicated,
            PublicAidStatus {
                department: Department::Engineering,
                state: None,
                claimed_label: None,
                stock: vec![StockReading {
                    class: Some(Remedy::Coolant),
                    remaining: Units::whole(20),
                    room: Units::whole(5),
                    ..default()
                }],
                notice: None,
            },
        ));
        settle(&mut server, &mut client);
        let world = client.world_mut();
        let review = world
            .query::<&DonationReview>()
            .single(world)
            .unwrap()
            .clone();
        assert_eq!(review.revision, 37);
        let remote = &review.bottles[0];
        assert!(world.get::<Container>(remote.bottle).is_some());
        assert_eq!(
            world.get::<crate::machines::DonationSlot>(remote.bottle),
            Some(&crate::machines::DonationSlot(2))
        );
        assert_eq!(
            (remote.take, remote.keep),
            (Units::whole(5), Units::whole(7))
        );
        let shelf = world.query::<&PublicAidStatus>().single(world).unwrap();
        assert_eq!(shelf.stock[0].class, Some(Remedy::Coolant));
        assert_eq!(shelf.stock[0].room, Units::whole(5));
    }

    #[test]
    fn machine_occupancy_replicates_with_a_mapped_entity() {
        // `in_use_by` holds a server entity id, which is meaningless to a
        // client until mapped. This is the check that `#[entities]` is doing
        // its job — without it the client would show the wrong chemist, or a
        // dangling id.
        let (mut server, mut client) = connected_pair();

        let chemist = server.world_mut().spawn(Replicated).id();
        server.world_mut().spawn((
            Replicated,
            Machine {
                kind: crate::machines::MachineKind::ChemMaster5000,
                in_use_by: Some(chemist),
                access: default(),
                disabled_for: 0.0,
            },
        ));

        server.update();
        server.exchange_with_client(&mut client);
        client.update();
        server.exchange_with_client(&mut client);
        client.update();

        let mut query = client.world_mut().query::<&Machine>();
        let machines: Vec<&Machine> = query.iter(client.world()).collect();
        assert_eq!(machines.len(), 1, "client should see the machine");

        let occupant = machines[0].in_use_by.expect("occupancy should replicate");
        assert!(
            client.world().get_entity(occupant).is_ok(),
            "the mapped entity must exist on the client, not dangle at the server's id"
        );
    }

    /// `parse_args` takes owned `String`s, the way `std::env::args()` yields
    /// them.
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn steams_own_connect_lobby_argument_is_a_join() {
        // Accepting an invite with the game closed is not a callback at all:
        // Steam relaunches the executable with this argument and fires
        // nothing. Ignoring it — which is what an unknown flag used to do —
        // drops the player on the main menu having clicked Join, with no
        // indication anything was even attempted.
        assert_eq!(
            LaunchMode::parse_args(args(&["+connect_lobby", "109775241234567890"])),
            Some(LaunchMode::JoinSteam(steam::LobbyId::from_raw(
                109775241234567890
            )))
        );
        // A lobby id that is not a number is not a reason to dial lobby 0.
        assert_eq!(
            LaunchMode::parse_args(args(&["+connect_lobby", "not-a-lobby"])),
            None
        );
        assert_eq!(LaunchMode::parse_args(args(&["+connect_lobby"])), None);
    }

    #[test]
    fn the_existing_flags_still_parse() {
        // A regression net around splitting `from_args` in two.
        assert_eq!(
            LaunchMode::parse_args(args(&["--solo"])),
            Some(LaunchMode::Singleplayer)
        );
        assert_eq!(
            LaunchMode::parse_args(args(&["--host"])),
            Some(LaunchMode::Host)
        );
        assert_eq!(
            LaunchMode::parse_args(args(&["--host-steam"])),
            Some(LaunchMode::HostSteam)
        );
        assert_eq!(
            LaunchMode::parse_args(args(&["--join", "192.168.1.40"])),
            Some(LaunchMode::Join(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)),
                DEFAULT_PORT
            )))
        );
        // `--join` with nothing after it is the second-window case.
        assert_eq!(
            LaunchMode::parse_args(args(&["--join"])),
            Some(LaunchMode::Join(loopback_address()))
        );
        assert_eq!(LaunchMode::parse_args(args(&[])), None);
        assert_eq!(LaunchMode::parse_args(args(&["--unrecognised"])), None);
    }

    #[test]
    fn a_speed_flag_is_read_from_anywhere_on_the_command_line() {
        // The whole reason `parse_speed` is not part of `parse_args`: that
        // returns on the first flag it recognizes, so the realistic invocation
        // — `--solo --speed 4` — would silently drop the speed.
        assert_eq!(parse_speed(args(&["--solo", "--speed", "4"])), Some(4.0));
        assert_eq!(parse_speed(args(&["--speed", "4", "--solo"])), Some(4.0));
        assert_eq!(parse_speed(args(&["--speed", "2.5"])), Some(2.5));
        assert_eq!(parse_speed(args(&[])), None);
        assert_eq!(parse_speed(args(&["--solo"])), None);
    }

    #[test]
    fn a_speed_that_would_stop_or_wreck_the_clock_is_refused() {
        // Zero and negative read as "stop the game", which is what pausing is
        // for; falling back to real time is the honest response to a flag that
        // cannot mean what it says.
        assert_eq!(parse_speed(args(&["--speed", "0"])), None);
        assert_eq!(parse_speed(args(&["--speed", "-3"])), None);
        assert_eq!(parse_speed(args(&["--speed", "nan"])), None);
        assert_eq!(parse_speed(args(&["--speed", "inf"])), None);
        assert_eq!(parse_speed(args(&["--speed", "fast"])), None);
        assert_eq!(parse_speed(args(&["--speed"])), None);
        // Clamped rather than refused: the intent is legible, and honouring
        // it literally would make a single frame step further than the
        // movement and body-spacing checks can resolve.
        assert_eq!(
            parse_speed(args(&["--speed", "1000"])),
            Some(MAX_SIMULATION_SPEED)
        );
    }

    #[test]
    fn launch_mode_defaults_to_singleplayer() {
        // Nothing on the command line must mean a normal single-chemist shift;
        // networking is opt-in.
        assert_eq!(LaunchMode::default(), LaunchMode::Singleplayer);
    }

    /// Runs `is_authority` for a given mode the way a run condition would.
    fn authority_for(mode: Option<LaunchMode>) -> bool {
        let mut world = World::new();
        if let Some(mode) = mode {
            world.insert_resource(mode);
        }
        world
            .run_system_cached(is_authority)
            .expect("run condition")
    }

    #[test]
    fn only_a_joining_process_gives_up_authority() {
        // The whole simulation hangs off this: singleplayer and a host both
        // run the lab, a joining client never does. Getting it from the launch
        // mode rather than the connection state is what stops a client that is
        // still handshaking from building its own copy of the room and then
        // receiving the server's on top.
        assert!(authority_for(Some(LaunchMode::Singleplayer)));
        assert!(authority_for(Some(LaunchMode::Host)));
        assert!(authority_for(Some(LaunchMode::HostSteam)));
        assert!(!authority_for(Some(LaunchMode::Join(loopback_address()))));
        assert!(!authority_for(Some(LaunchMode::JoinSteam(
            steam::LobbyId::from_raw(1)
        ))));
        assert!(
            authority_for(None),
            "a headless test with no launch mode is driving the simulation itself"
        );
    }

    /// Records whether a reader saw the shared state change this frame, which
    /// is what the real broadcasts key off.
    #[derive(Resource, Default)]
    struct SawChange(bool);

    fn watch_shift(shift: Res<crate::orders::Shift>, mut saw: ResMut<SawChange>) {
        if shift.is_changed() {
            saw.0 = true;
        }
    }

    #[test]
    fn a_joining_chemist_is_sent_the_shared_state_again() {
        // The three snapshot broadcasts only fire on change. Without this the
        // second chemist runs on their own `save.ron` until the host happens
        // to discover something — so the two of them read different books,
        // and the only symptom is a recipe one can make and the other cannot.
        let mut app = App::new();
        app.init_resource::<crate::orders::Shift>()
            .init_resource::<SawChange>()
            .add_systems(Update, (resync_on_join, watch_shift).chain());

        // First frame: inserting the resource counts as a change on its own.
        app.update();
        app.world_mut().resource_mut::<SawChange>().0 = false;

        app.update();
        assert!(
            !app.world().resource::<SawChange>().0,
            "a quiet frame with nobody joining must not resend anything"
        );

        app.world_mut()
            .spawn(ConnectedAccount(AccountId::from_bytes([1; 16])));
        app.update();
        assert!(
            app.world().resource::<SawChange>().0,
            "a chemist joining must trigger a fresh snapshot"
        );
    }

    #[test]
    fn a_bare_address_picks_up_the_default_port() {
        // What someone actually types when the host reads their IP out loud.
        assert_eq!(
            parse_address("192.168.1.40"),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)),
                DEFAULT_PORT
            ))
        );
        // An explicit port still wins.
        assert_eq!(
            parse_address("192.168.1.40:9999"),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)),
                9999
            ))
        );
        assert_eq!(parse_address("not an address at all"), None);
    }

    #[test]
    fn the_host_never_advertises_only_loopback() {
        // Binding or advertising loopback alone is the bug that looks exactly
        // like a firewall problem: a second window on this machine works, and
        // nothing else on the network can get in.
        let mut public = Vec::new();
        public.extend(lan_address());
        public.push(loopback_address());

        assert!(
            public.contains(&loopback_address()),
            "a second window on this machine must still be able to join"
        );
        if let Some(lan) = lan_address() {
            assert_ne!(
                lan.ip(),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "the routable address must not be loopback"
            );
            assert_eq!(lan.port(), DEFAULT_PORT);
        }
    }

    #[test]
    fn a_bare_ip_hints_without_touching_dns() {
        // `parse_address`'s non-blocking first step: an already-literal
        // address must never fall through to a resolve.
        assert_eq!(
            parse_literal_address("192.168.1.40"),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)),
                DEFAULT_PORT
            ))
        );
        assert_eq!(
            parse_literal_address("192.168.1.40:9999"),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)),
                9999
            ))
        );
        // A hostname is not a literal — this must say so rather than resolve.
        assert_eq!(parse_literal_address("some-machine.local"), None);
    }

    /// Records the last reason `report_join_failure` wrote, the way the real
    /// menu-side handler reads it — reused by both cases below rather than
    /// each reaching into `Messages<ConnectFailed>` directly.
    #[derive(Resource, Default)]
    struct SawFailure(Option<String>);

    fn watch_failure(mut failed: MessageReader<ConnectFailed>, mut saw: ResMut<SawFailure>) {
        if let Some(failure) = failed.read().last() {
            saw.0 = Some(failure.reason.clone());
        }
    }

    #[test]
    fn a_handshake_with_no_client_at_all_is_still_reported() {
        // The earliest failures — socket bind, transport creation — never get
        // as far as inserting a `RenetClient`. Without this, a `None` client
        // would have no way to report anything, and `Connecting` would hang
        // exactly as silently as before this feature existed.
        let mut app = App::new();
        app.add_message::<ConnectFailed>()
            .init_resource::<SawFailure>()
            .add_systems(Update, (report_join_failure, watch_failure).chain());
        app.update();

        assert_eq!(
            app.world().resource::<SawFailure>().0.as_deref(),
            Some("could not reach the host — check the address, and that it's still open")
        );
    }

    #[test]
    fn a_netcode_timeout_reads_as_the_same_friendly_message() {
        // `renetcode`'s own ~15s connect timeout ends with the transport
        // calling `disconnect_due_to_transport`, which renet reports as
        // `DisconnectReason::Transport` — not anything reagent-specific. This
        // is the ordinary case a real timed-out join actually hits, so it
        // gets the plain-English message rather than the raw variant name.
        let mut client = RenetClient::new(ConnectionConfig::default());
        client.disconnect_due_to_transport();

        let mut app = App::new();
        app.insert_resource(client)
            .add_message::<ConnectFailed>()
            .init_resource::<SawFailure>()
            .add_systems(Update, (report_join_failure, watch_failure).chain());
        app.update();

        assert_eq!(
            app.world().resource::<SawFailure>().0.as_deref(),
            Some("could not reach the host — check the address, and that it's still open")
        );
    }

    #[test]
    fn a_connecting_client_only_reaches_playing_after_account_acceptance() {
        let account = AccountId::from_bytes([7; 16]);
        let mut client = App::new();
        client
            .add_plugins((MinimalPlugins, StatesPlugin))
            .init_state::<AppState>()
            .insert_resource(LocalAccount { id: account })
            .add_message::<AccountDecision>()
            .add_message::<ConnectFailed>()
            .add_systems(Update, finish_joining);
        client
            .world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Connecting);
        client.update();
        assert_eq!(
            *client.world().resource::<State<AppState>>().get(),
            AppState::Connecting,
            "transport connectivity alone must not enter the lab"
        );

        client
            .world_mut()
            .write_message(AccountDecision::Accepted { account });
        client.update();
        client.update();

        assert_eq!(
            *client.world().resource::<State<AppState>>().get(),
            AppState::Playing,
            "the lab starts only after the host binds this exact account"
        );
    }

    #[test]
    fn account_binding_is_idempotent_but_rejects_duplicate_live_accounts() {
        let account = AccountId::from_bytes([9; 16]);
        let mut app = App::new();
        app.add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            .add_systems(Update, bind_accounts);
        let first = app.world_mut().spawn(AuthorizedClient).id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(first),
            message: AccountHello {
                account,
                look: None,
            },
        });
        app.update();
        assert_eq!(
            app.world().get::<ConnectedAccount>(first).unwrap().0,
            account
        );

        // Repeating the same hello is harmless and does not disconnect.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(first),
            message: AccountHello {
                account,
                look: None,
            },
        });
        app.update();
        assert!(app
            .world()
            .resource::<Messages<DisconnectRequest>>()
            .is_empty());

        let second = app.world_mut().spawn(AuthorizedClient).id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(second),
            message: AccountHello {
                account,
                look: None,
            },
        });
        app.update();
        assert!(app.world().get::<ConnectedAccount>(second).is_none());
        assert_eq!(
            app.world().resource::<Messages<DisconnectRequest>>().len(),
            1,
            "a second live connection cannot control the same saved chemist"
        );
    }

    #[test]
    fn a_guests_new_look_is_saved_under_their_account_and_a_refused_one_is_not() {
        let account = AccountId::from_bytes([12; 16]);
        let look = CrewAppearance {
            species: crate::crew::appearance::CrewSpecies::Loop,
            skin_tone: 4,
            ..default()
        };
        let mut app = App::new();
        app.add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            .init_resource::<crate::player::PlayerLooks>()
            .add_systems(Update, bind_accounts);
        let first = app.world_mut().spawn(AuthorizedClient).id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(first),
            message: AccountHello {
                account,
                look: Some(look),
            },
        });
        app.update();
        let saved = |app: &App| {
            app.world()
                .resource::<crate::player::PlayerLooks>()
                .0
                .get(&account)
                .copied()
        };
        assert_eq!(saved(&app), Some(look));

        // A duplicate connection is refused before it can restyle anyone.
        let second = app.world_mut().spawn(AuthorizedClient).id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(second),
            message: AccountHello {
                account,
                look: Some(CrewAppearance::default()),
            },
        });
        app.update();
        assert_eq!(saved(&app), Some(look));
    }

    #[test]
    fn simultaneous_account_claims_cannot_bypass_duplicate_detection() {
        let account = AccountId::from_bytes([11; 16]);
        let mut app = App::new();
        app.add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            .add_systems(Update, bind_accounts);
        let first = app.world_mut().spawn(AuthorizedClient).id();
        let second = app.world_mut().spawn(AuthorizedClient).id();
        for client in [first, second] {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Client(client),
                message: AccountHello {
                    account,
                    look: None,
                },
            });
        }
        app.update();

        let accepted = [first, second]
            .into_iter()
            .filter(|client| app.world().get::<ConnectedAccount>(*client).is_some())
            .count();
        assert_eq!(accepted, 1);
        assert_eq!(
            app.world().resource::<Messages<DisconnectRequest>>().len(),
            1
        );
    }

    /// The host's chosen cap is enforced on the server, not only in the UI.
    ///
    /// `steam::poll_lobby_join` refuses a full lobby guest-side, which is where
    /// the player-visible message comes from — but a client that skipped that
    /// check must still be turned away here, which is why the cap lives in
    /// `bind_accounts` as well as in the lobby screen.
    #[test]
    fn a_host_whose_seats_are_closed_refuses_the_next_account() {
        let mut app = App::new();
        app.add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            // Two seats: the host's own, plus room for exactly one guest.
            .insert_resource(lobby::LobbySettings {
                open_slots: 2,
                ..default()
            })
            .add_systems(Update, bind_accounts);
        let first = app.world_mut().spawn(AuthorizedClient).id();
        let second = app.world_mut().spawn(AuthorizedClient).id();
        for (client, byte) in [(first, 21), (second, 22)] {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Client(client),
                message: AccountHello {
                    account: AccountId::from_bytes([byte; 16]),
                    look: None,
                },
            });
        }
        app.update();

        assert!(
            app.world().get::<ConnectedAccount>(first).is_some(),
            "the one open seat must still be fillable"
        );
        assert!(
            app.world().get::<ConnectedAccount>(second).is_none(),
            "a second guest must not get a seat the host closed"
        );
        assert_eq!(
            app.world().resource::<Messages<DisconnectRequest>>().len(),
            1,
            "the refused guest must be disconnected, not left half-joined"
        );
    }

    /// Without `LobbySettings` — a LAN game, a solo save, every other test —
    /// only the transport's own `MAX_REMOTE_CLIENTS` applies.
    #[test]
    fn without_a_host_cap_every_seat_stays_open() {
        let mut app = App::new();
        app.add_message::<FromClient<AccountHello>>()
            .add_message::<ToClients<AccountDecision>>()
            .add_message::<DisconnectRequest>()
            .add_systems(Update, bind_accounts);
        let clients: Vec<_> = (0..MAX_REMOTE_CLIENTS)
            .map(|_| app.world_mut().spawn(AuthorizedClient).id())
            .collect();
        for (index, client) in clients.iter().enumerate() {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Client(*client),
                message: AccountHello {
                    account: AccountId::from_bytes([index as u8 + 31; 16]),
                    look: None,
                },
            });
        }
        app.update();

        assert!(
            clients
                .iter()
                .all(|client| app.world().get::<ConnectedAccount>(*client).is_some()),
            "no host cap means no extra rejection"
        );
    }

    #[test]
    fn chemistry_schema_and_four_person_capacity_are_pinned() {
        assert_eq!(
            PROTOCOL_ID,
            chemistry_protocol_id(
                include_bytes!("../../assets/data/chem.reagents.ron"),
                include_bytes!("../../assets/data/chem.reactions.ron"),
                include_bytes!("../../assets/data/station.produce.ron"),
                chem_sim::StatusKind::NETWORK_SCHEMA.as_bytes(),
                crate::containers::ContainerKind::NETWORK_SCHEMA.as_bytes(),
                PROTOCOL_REVISION,
            )
        );
        assert_ne!(
            PROTOCOL_ID,
            chemistry_protocol_id(
                b"changed reagent catalog",
                include_bytes!("../../assets/data/chem.reactions.ron"),
                include_bytes!("../../assets/data/station.produce.ron"),
                chem_sim::StatusKind::NETWORK_SCHEMA.as_bytes(),
                crate::containers::ContainerKind::NETWORK_SCHEMA.as_bytes(),
                PROTOCOL_REVISION,
            ),
            "catalog changes must invalidate multiplayer compatibility"
        );
        assert_eq!(MAX_REMOTE_CLIENTS, 3);
        assert_eq!(steam::LOBBY_CAPACITY, 4);
        assert_eq!(steam::MAX_REMOTE_CLIENTS, MAX_REMOTE_CLIENTS);
    }
    #[test]
    fn cult_public_ritual_state_replicates_to_current_and_late_guests_and_despawns() {
        use crate::cult::presentation::{RitualPhase, RitualPresentation};
        let (mut server, mut client) = connected_pair();
        let public = server
            .world_mut()
            .spawn((
                Replicated,
                Transform::default(),
                RitualPresentation {
                    campaign: crate::arc::CampaignId(77),
                    phase: RitualPhase::Finale,
                    seconds_left: 94,
                    treated: Units::whole(7),
                    needed: Units::whole(40),
                },
            ))
            .id();
        // The authority has secret attendance beside it; it is never registered for replication.
        server.insert_resource(crate::cult::RiteOpen {
            campaign: crate::arc::CampaignId(77),
            remaining: 94.0,
            ..default()
        });
        settle(&mut server, &mut client);
        assert_eq!(
            client
                .world_mut()
                .query::<&RitualPresentation>()
                .single(client.world())
                .unwrap()
                .treated,
            Units::whole(7)
        );
        assert!(client
            .world()
            .get_resource::<crate::cult::RiteOpen>()
            .is_none());
        server
            .world_mut()
            .get_mut::<RitualPresentation>(public)
            .unwrap()
            .treated = Units::whole(15);
        server
            .world_mut()
            .get_mut::<RitualPresentation>(public)
            .unwrap()
            .seconds_left = 30;
        settle(&mut server, &mut client);
        let mut late = App::new();
        late.add_plugins((
            MinimalPlugins,
            StatesPlugin,
            RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
        ));
        register_replication(&mut late);
        late.add_mapped_client_message::<crate::order_intake::OpenOrderConversation>(
            Channel::Ordered,
        )
        .add_mapped_client_message::<crate::order_intake::AcceptOrder>(Channel::Ordered)
        .add_mapped_server_message::<crate::order_intake::OrderConversationOpened>(
            Channel::Ordered,
        );
        late.finish();
        server.connect_client(&mut late);
        settle(&mut server, &mut late);
        let current = late
            .world_mut()
            .query::<&RitualPresentation>()
            .single(late.world())
            .unwrap();
        assert_eq!(current.treated, Units::whole(15));
        assert_eq!(current.seconds_left, 30);
        assert!(late
            .world()
            .get_resource::<crate::cult::RiteOpen>()
            .is_none());
        server.world_mut().despawn(public);
        settle(&mut server, &mut client);
        settle(&mut server, &mut late);
        assert_eq!(
            client
                .world_mut()
                .query::<&RitualPresentation>()
                .iter(client.world())
                .count(),
            0
        );
        assert_eq!(
            late.world_mut()
                .query::<&RitualPresentation>()
                .iter(late.world())
                .count(),
            0
        );
    }
}
