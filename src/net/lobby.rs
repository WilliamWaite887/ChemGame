//! The pre-game lobby: four seats, ready flags, and a launch countdown.
//!
//! Everything here is *state and arithmetic*, deliberately separated from the
//! Steam calls that feed it (`net::steam`) and the screen that draws it
//! (`menu`). That split is what makes the rules testable: a lobby's seat
//! layout, whether the host may close another seat, whether everyone is ready,
//! and how much countdown is left are all pure functions over a member list,
//! so the tests at the bottom of this file run with no Steam, no Bevy app, and
//! no clock.
//!
//! # Why Steam lobby data rather than replication
//!
//! A pre-game lobby is a handful of key-value pairs shared by up to four
//! people who have not started a game yet. Steam matchmaking already provides
//! exactly that — room data written by the owner, per-member data each member
//! writes for themselves — so no `RenetServer`, `RenetClient` or replicon
//! plumbing exists until the host actually launches. `OnEnter(AppState::
//! Playing)` keeps sole ownership of creating the transport, and none of this
//! module touches that lifecycle.
//!
//! # Who writes what
//!
//! | Key | Scope | Writer |
//! |---|---|---|
//! | `chem_protocol` | room | host — the compatibility fingerprint, predates this module |
//! | `open_slots` | room | host — how many of the four seats are open |
//! | `state` | room | host — `lobby` or `playing` |
//! | `launch_at` | room | host — when the countdown started |
//! | `looks` | room | host — the accounts its save already has a look for |
//! | `ready` | member | each member, for themselves |
//! | `ping_color` | member | each member, for themselves |
//!
//! `set_lobby_data` is owner-only, so the host is the single writer of every
//! room key and there is no ordering question about the countdown: guests
//! render what the room says and never decide anything.

use std::time::Duration;

use bevy::prelude::*;
use bevy_steamworks::{LobbyType, SteamId};
use serde::{Deserialize, Serialize};

pub(super) use super::steam::LOBBY_CAPACITY;

/// Lobby data keys. Short ASCII, far inside Steam's key length limit.
pub(super) const OPEN_SLOTS_KEY: &str = "open_slots";
pub(super) const STATE_KEY: &str = "state";
pub(super) const LAUNCH_AT_KEY: &str = "launch_at";
pub(super) const READY_KEY: &str = "ready";
pub(super) const PING_COLOR_KEY: &str = "ping_color";
/// Every account with a saved look, as concatenated `AccountId` hex. A guest
/// not in it builds a look before taking a seat.
pub(super) const LOOKS_KEY: &str = "looks";

/// `state` values.
pub(super) const STATE_LOBBY: &str = "lobby";
pub(super) const STATE_PLAYING: &str = "playing";

/// The value a ready member publishes under [`READY_KEY`].
pub(super) const READY_YES: &str = "1";

/// How long between pressing Launch and the lab opening.
///
/// Long enough for someone to say "wait" by un-readying, short enough that
/// nobody sits through it twice on purpose.
pub(super) const LAUNCH_COUNTDOWN: Duration = Duration::from_secs(3);

/// One of four pre-game seats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Somebody is here. `host` is the lobby owner, who is ready by default.
    Filled {
        member: SteamId,
        ready: bool,
        host: bool,
    },
    /// Empty and joinable.
    Open,
    /// Empty because the host capped the lobby below four.
    Closed,
}

/// Lays four seats out from the lobby's members and the host's cap.
///
/// Occupied seats come first in Steam's own member order, so nobody appears to
/// move between frames as others come and go; the remainder are [`Slot::Open`]
/// up to `open_slots` and [`Slot::Closed`] after it.
///
/// `members` is `(id, ready)` pairs as read from Steam, and `open_slots` is
/// clamped into 1..=[`LOBBY_CAPACITY`] so a malformed or missing `open_slots`
/// key cannot produce a lobby with no seats.
pub fn slots(
    members: &[(SteamId, bool)],
    host: SteamId,
    open_slots: usize,
) -> [Slot; LOBBY_CAPACITY] {
    let open_slots = open_slots.clamp(1, LOBBY_CAPACITY);
    let mut seats = [Slot::Closed; LOBBY_CAPACITY];
    for (seat, (member, ready)) in seats.iter_mut().zip(members.iter().take(LOBBY_CAPACITY)) {
        *seat = Slot::Filled {
            member: *member,
            ready: *ready,
            host: *member == host,
        };
    }
    // Everything past the occupied seats is Open while it is inside the cap.
    // A seat closed *under* someone cannot happen through the UI — `can_close`
    // refuses it — but if Steam ever hands back more members than the cap, the
    // occupied rows above still win, which is the honest rendering.
    let occupied = members.len().min(LOBBY_CAPACITY);
    for seat in seats.iter_mut().take(open_slots).skip(occupied) {
        *seat = Slot::Open;
    }
    seats
}

/// Whether the host may close one more seat.
///
/// `occupied.max(1)` is the floor: the host's own seat can never be closed, so
/// even an impossibly empty member list leaves `open_slots >= 1`. An occupied
/// seat is never closable either — that is a kick, which is a different
/// feature with its own consent question, and refusing it here is what keeps
/// `open_slots` from ever contradicting who is actually sitting down.
pub fn can_close(occupied: usize, open_slots: usize) -> bool {
    open_slots > occupied.max(1)
}

/// Whether the host may reopen a seat.
pub fn can_open(open_slots: usize) -> bool {
    open_slots < LOBBY_CAPACITY
}

/// The host is present and every guest has readied up.
///
/// The owner is skipped deliberately: the host is ready by default and pressing
/// Launch starts the countdown. An empty lobby cannot launch, but a host alone
/// can.
pub fn all_ready(members: &[(SteamId, bool)], host: SteamId) -> bool {
    members.iter().any(|(member, _)| *member == host)
        && members
            .iter()
            .filter(|(member, _)| *member != host)
            .all(|(_, ready)| *ready)
}

/// Whether one more chemist fits.
///
/// Written as `<` over a saturating subtraction so a seat closed under
/// somebody — impossible through the UI, but not through a race with Steam's
/// own member limit — reads as "no room" rather than wrapping into a very
/// large number of free seats.
pub fn has_room(occupied: usize, open_slots: usize) -> bool {
    occupied < open_slots.clamp(1, LOBBY_CAPACITY)
}

/// Seconds left on the countdown, or `None` once it has run out.
///
/// Counts from the moment the countdown *started* rather than to a deadline,
/// because the host's clock and each guest's are different clocks: a guest
/// measures from when it first saw `launch_at`, and only the host's own timer
/// actually fires. `now` before `started` (a clock that stepped backwards)
/// reports the full duration rather than panicking on the subtraction.
pub fn remaining(started: Duration, now: Duration) -> Option<f32> {
    let elapsed = now.saturating_sub(started);
    if elapsed >= LAUNCH_COUNTDOWN {
        return None;
    }
    Some((LAUNCH_COUNTDOWN - elapsed).as_secs_f32())
}

/// What the player chose on the visibility screen.
///
/// Two options rather than Steam's four, because only two of them mean
/// anything without a lobby browser: `Public` differs from `FriendsOnly` only
/// in appearing in `request_lobby_list` searches, and this game never runs
/// one. See `menu::show_lobby_visibility_screen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Only an explicit invite gets you in.
    InviteOnly,
    /// Any Steam friend can join from their friends list.
    Friends,
}

impl Visibility {
    pub fn lobby_type(self) -> LobbyType {
        match self {
            Visibility::InviteOnly => LobbyType::Private,
            Visibility::Friends => LobbyType::FriendsOnly,
        }
    }
}

#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PingColor {
    #[default]
    Red,
    Yellow,
    Green,
    Blue,
}

impl PingColor {
    pub(crate) const ALL: [Self; LOBBY_CAPACITY] =
        [Self::Red, Self::Yellow, Self::Green, Self::Blue];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
        }
    }

    pub(crate) fn from_lobby_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.label() == value)
    }

    pub(crate) fn tint(self) -> Color {
        match self {
            Self::Red => Color::srgb(1.0, 0.39, 0.36),
            Self::Yellow => Color::srgb(1.0, 0.83, 0.32),
            Self::Green => Color::srgb(0.30, 0.89, 0.53),
            Self::Blue => Color::srgb(0.36, 0.72, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemberPingColor {
    member: SteamId,
    color: PingColor,
    chosen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LobbyPingColors(Vec<MemberPingColor>);

impl LobbyPingColors {
    pub(super) fn resolve(mut members: Vec<(SteamId, Option<PingColor>)>, host: SteamId) -> Self {
        // Steam can deliver simultaneous choices. Every peer breaks the tie the same way.
        members.sort_by_key(|(member, _)| (*member != host, member.raw()));
        members.truncate(LOBBY_CAPACITY);
        let mut colors = Self(Vec::with_capacity(members.len()));
        for (member, preference) in &members {
            if let Some(color) = preference.filter(|color| colors.is_available_to(*member, *color))
            {
                colors.0.push(MemberPingColor {
                    member: *member,
                    color,
                    chosen: true,
                });
            }
        }
        for (member, _) in members {
            if colors.color_for(member).is_some() {
                continue;
            }
            if let Some(color) = PingColor::ALL
                .into_iter()
                .find(|color| !colors.0.iter().any(|entry| entry.color == *color))
            {
                colors.0.push(MemberPingColor {
                    member,
                    color,
                    chosen: false,
                });
            }
        }
        colors
    }

    pub(crate) fn color_for(&self, member: SteamId) -> Option<PingColor> {
        self.0
            .iter()
            .find(|entry| entry.member == member)
            .map(|entry| entry.color)
    }

    pub(crate) fn is_available_to(&self, member: SteamId, color: PingColor) -> bool {
        !self
            .0
            .iter()
            .any(|entry| entry.chosen && entry.member != member && entry.color == color)
    }
}

/// The authority keeps the colors agreed in the lobby when it opens the lab.
#[derive(Resource, Debug, Default)]
pub(crate) struct SessionPingColors {
    pub(crate) host: PingColor,
    lobby: LobbyPingColors,
}

impl SessionPingColors {
    pub(super) fn from_lobby(lobby: LobbyPingColors, host: SteamId) -> Self {
        Self {
            host: lobby.color_for(host).unwrap_or_default(),
            lobby,
        }
    }

    pub(super) fn for_guest(
        &self,
        member: Option<SteamId>,
        lobby_members: &[SteamId],
        used: &[PingColor],
    ) -> PingColor {
        if let Some(color) = member
            .and_then(|member| self.lobby.color_for(member))
            .filter(|color| !used.contains(color))
        {
            return color;
        }
        let mut free = PingColor::ALL
            .into_iter()
            .filter(|color| !used.contains(color));
        // A late guest can use a departed player's color. Give original lobby members
        // time to connect before handing their colors out to someone else.
        free.clone()
            .find(|color| {
                !self
                    .lobby
                    .0
                    .iter()
                    .any(|entry| entry.color == *color && lobby_members.contains(&entry.member))
            })
            .or_else(|| free.next())
            .unwrap_or_default()
    }
}

/// The pre-game lobby as this process last saw it.
///
/// Rebuilt by `steam::poll_lobby_view` from Steam's own state; the UI renders
/// from this and never calls Steam itself. `PartialEq` is what lets the poll
/// only mark it changed when something really changed, so the screen is not
/// despawned and rebuilt every frame — the same trick `menu::refresh_save_
/// screen` plays with `PendingDelete`.
#[derive(Resource, Debug, PartialEq)]
pub struct LobbyView {
    pub slots: [Slot; LOBBY_CAPACITY],
    pub(crate) ping_colors: LobbyPingColors,
    pub(crate) local_member: Option<SteamId>,
    pub open_slots: usize,
    pub i_am_host: bool,
    pub i_am_ready: bool,
    /// Seconds left, while a countdown is running.
    pub countdown: Option<f32>,
    /// The host has launched; a guest should dial.
    pub launched: bool,
    /// The lobby lost its owner — the host quit rather than launching.
    pub host_left: bool,
}

impl Default for LobbyView {
    fn default() -> Self {
        Self {
            slots: [Slot::Closed; LOBBY_CAPACITY],
            ping_colors: LobbyPingColors::default(),
            local_member: None,
            open_slots: LOBBY_CAPACITY,
            i_am_host: false,
            i_am_ready: false,
            countdown: None,
            launched: false,
            host_left: false,
        }
    }
}

impl LobbyView {
    /// How many seats are taken.
    pub fn occupied(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| matches!(slot, Slot::Filled { .. }))
            .count()
    }

    /// Whether everyone currently seated is ready, including a solo host.
    /// Also used during the countdown, when `can_launch` is intentionally false.
    pub fn everyone_ready(&self) -> bool {
        let Some(host) = self.slots.iter().find_map(|slot| match slot {
            Slot::Filled {
                member, host: true, ..
            } => Some(*member),
            _ => None,
        }) else {
            return false;
        };
        let members: Vec<_> = self
            .slots
            .iter()
            .filter_map(|slot| match slot {
                Slot::Filled { member, ready, .. } => Some((*member, *ready)),
                _ => None,
            })
            .collect();
        all_ready(&members, host)
    }

    /// Whether the host's Launch button should be live.
    ///
    /// Uses the same readiness rule as the running countdown.
    pub fn can_launch(&self) -> bool {
        self.i_am_host && self.countdown.is_none() && self.everyone_ready()
    }
}

/// The host's own pre-game choices. Only a host has this.
#[derive(Resource, Debug)]
pub struct LobbySettings {
    pub open_slots: usize,
    /// Mirrors the last value handed to `set_lobby_joinable`, so the FFI call
    /// happens on change rather than every frame.
    pub joinable: bool,
    /// When the countdown started, on this process's own `Time<Real>`.
    pub launch_at: Option<Duration>,
}

impl Default for LobbySettings {
    fn default() -> Self {
        Self {
            open_slots: LOBBY_CAPACITY,
            joinable: true,
            launch_at: None,
        }
    }
}

/// A lobby button the player pressed, waiting for the system that holds
/// `Res<steam::Client>` to carry it out.
///
/// The same split `PendingDelete` uses in `menu`: the click handler only
/// records the intent, and another system acts on it. That is what keeps
/// `menu::handle_menu_clicks` free of Steam entirely, which every menu test
/// depends on — they run with no Steam client in the world at all.
#[derive(Resource, Default, Debug)]
pub struct LobbyIntent(pub Option<LobbyCommand>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LobbyCommand {
    Create(Visibility),
    SetPingColor(PingColor),
    ToggleReady,
    Launch,
    CancelLaunch,
    CloseSlot,
    OpenSlot,
    Invite,
    Leave,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: u64) -> SteamId {
        SteamId::from_raw(raw)
    }

    const HOST: u64 = 1;

    #[test]
    fn ping_colors_resolve_distinctly_even_when_lobby_reads_arrive_in_different_orders() {
        use PingColor::{Blue, Green, Red, Yellow};

        let host = id(HOST);
        let members = vec![
            (id(4), Some(Blue)),
            (host, None),
            (id(3), Some(Red)),
            (id(2), Some(Blue)),
        ];
        let colors = LobbyPingColors::resolve(members.clone(), host);
        let other_view = LobbyPingColors::resolve(members.into_iter().rev().collect(), host);
        assert_eq!(colors, other_view);
        assert_eq!(colors.color_for(host), Some(Yellow));
        assert_eq!(colors.color_for(id(2)), Some(Blue));
        assert_eq!(colors.color_for(id(3)), Some(Red));
        assert_eq!(colors.color_for(id(4)), Some(Green));
        assert!(!colors.is_available_to(id(4), Blue));
        assert!(colors.is_available_to(id(4), Yellow));
    }

    #[test]
    fn late_joiners_use_free_colors_without_taking_a_connecting_players_color() {
        use PingColor::{Blue, Green, Red, Yellow};

        let host = id(HOST);
        let colors = LobbyPingColors::resolve(
            vec![
                (host, Some(Blue)),
                (id(2), Some(Yellow)),
                (id(3), Some(Green)),
            ],
            host,
        );
        let session = SessionPingColors::from_lobby(colors, host);
        assert_eq!(SessionPingColors::default().host, Red);
        assert_eq!(session.host, Blue);
        let members = [host, id(2), id(4)];
        assert_eq!(session.for_guest(Some(id(2)), &members, &[Blue]), Yellow);
        assert_eq!(session.for_guest(Some(id(4)), &members, &[Blue]), Red);
        assert_eq!(
            session.for_guest(Some(id(4)), &members, &[Blue, Red]),
            Green
        );
    }

    #[test]
    fn four_members_fill_every_slot() {
        let members = [
            (id(HOST), false),
            (id(2), true),
            (id(3), true),
            (id(4), false),
        ];
        let seats = slots(&members, id(HOST), LOBBY_CAPACITY);

        assert!(
            !seats.iter().any(|s| matches!(s, Slot::Open | Slot::Closed)),
            "a full lobby has no empty seats: {seats:?}"
        );
        assert_eq!(
            seats[0],
            Slot::Filled {
                member: id(HOST),
                ready: false,
                host: true
            },
            "the owner must be marked as the host"
        );
        assert!(
            matches!(seats[1], Slot::Filled { host: false, .. }),
            "a guest must not be marked as the host"
        );
    }

    #[test]
    fn closing_a_slot_shrinks_the_cap_but_never_below_the_host() {
        // A host alone may close down to one seat — their own — and no further.
        assert!(can_close(1, 4));
        assert!(can_close(1, 3));
        assert!(can_close(1, 2));
        assert!(
            !can_close(1, 1),
            "the host's own seat must never be closable"
        );
        // Even an empty member list cannot close the last seat.
        assert!(!can_close(0, 1));
    }

    #[test]
    fn an_occupied_slot_cannot_be_closed() {
        // Three people in three open seats: closing would be a kick.
        assert!(!can_close(3, 3));
        // And the rows themselves render as Filled, which is what disables the
        // button in the UI.
        let members = [(id(HOST), false), (id(2), true), (id(3), true)];
        let seats = slots(&members, id(HOST), 3);
        assert!(seats
            .iter()
            .take(3)
            .all(|s| matches!(s, Slot::Filled { .. })));
        assert_eq!(seats[3], Slot::Closed);
    }

    #[test]
    fn the_host_is_not_asked_to_ready_up() {
        // The host is not ready, one guest is: that is launchable.
        let members = [(id(HOST), false), (id(2), true)];
        assert!(all_ready(&members, id(HOST)));

        // The host is ready by default, even with no guests.
        let alone = [(id(HOST), false)];
        assert!(all_ready(&alone, id(HOST)));
        assert!(!all_ready(&[], id(HOST)));
    }

    #[test]
    fn one_unready_guest_blocks_launch() {
        let members = [
            (id(HOST), false),
            (id(2), true),
            (id(3), true),
            (id(4), false),
        ];
        assert!(!all_ready(&members, id(HOST)));
    }

    #[test]
    fn a_full_lobby_has_no_room() {
        assert!(has_room(1, 4));
        assert!(has_room(3, 4));
        assert!(!has_room(4, 4));
        assert!(!has_room(2, 2));
        // A seat closed under someone must read as "no room", never wrap into
        // a large number of free seats.
        assert!(!has_room(4, 2));
        assert!(!has_room(3, 1));
    }

    #[test]
    fn reopening_a_slot_stops_at_capacity() {
        assert!(can_open(1));
        assert!(can_open(3));
        assert!(!can_open(LOBBY_CAPACITY));
    }

    #[test]
    fn countdown_reports_whole_seconds_remaining() {
        let start = Duration::from_secs(10);
        assert_eq!(remaining(start, start), Some(3.0));
        assert_eq!(
            remaining(start, start + Duration::from_millis(1500)),
            Some(1.5)
        );
        let nearly = remaining(start, start + Duration::from_millis(2990)).unwrap();
        assert!(nearly > 0.0 && nearly < 0.02, "{nearly} should be ~0.01");
        assert_eq!(
            remaining(start, start + LAUNCH_COUNTDOWN),
            None,
            "the countdown must end exactly at its duration"
        );
        assert_eq!(remaining(start, start + Duration::from_secs(4)), None);
        // A clock that stepped backwards must not panic on the subtraction.
        assert_eq!(remaining(start, Duration::ZERO), Some(3.0));
    }

    #[test]
    fn a_malformed_cap_still_leaves_the_host_a_seat() {
        // `open_slots` comes off the wire as a string the host wrote; a zero or
        // an absurd value must not produce a lobby nobody can sit in.
        let members = [(id(HOST), false)];
        for cap in [0, 99] {
            let seats = slots(&members, id(HOST), cap);
            assert!(
                matches!(seats[0], Slot::Filled { host: true, .. }),
                "cap {cap}: the host must always have their seat"
            );
        }
    }

    #[test]
    fn launch_requires_every_guest_who_is_present_to_be_ready() {
        let ready_guest = LobbyView {
            slots: slots(&[(id(HOST), false), (id(2), true)], id(HOST), 4),
            i_am_host: true,
            ..default()
        };
        assert!(ready_guest.can_launch());
        assert_eq!(ready_guest.occupied(), 2);

        let unready = LobbyView {
            slots: slots(&[(id(HOST), false), (id(2), false)], id(HOST), 4),
            i_am_host: true,
            ..default()
        };
        assert!(!unready.can_launch(), "an unready guest blocks Launch");

        let alone = LobbyView {
            slots: slots(&[(id(HOST), false)], id(HOST), 4),
            i_am_host: true,
            ..default()
        };
        assert!(alone.can_launch(), "a solo host is ready by default");

        let partial = LobbyView {
            slots: slots(
                &[(id(HOST), false), (id(2), true), (id(3), false)],
                id(HOST),
                4,
            ),
            i_am_host: true,
            countdown: Some(2.0),
            ..default()
        };
        assert!(
            !partial.everyone_ready(),
            "an unready guest cancels the countdown"
        );
        assert!(alone.everyone_ready(), "a solo countdown may finish");

        let guest = LobbyView {
            slots: slots(&[(id(HOST), false), (id(2), true)], id(HOST), 4),
            i_am_host: false,
            ..default()
        };
        assert!(!guest.can_launch(), "only the host may launch");

        let counting_down = LobbyView {
            slots: slots(&[(id(HOST), false), (id(2), true)], id(HOST), 4),
            i_am_host: true,
            countdown: Some(2.0),
            ..default()
        };
        assert!(
            !counting_down.can_launch(),
            "a countdown already running must not be restartable"
        );
    }

    #[test]
    fn invite_only_and_open_map_to_different_steam_lobby_types() {
        // The whole point of the choice: two options that actually differ.
        assert_ne!(
            Visibility::InviteOnly.lobby_type(),
            Visibility::Friends.lobby_type()
        );
    }
}
