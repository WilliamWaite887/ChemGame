# Privacy Policy

**ChemGame**

Last updated: 2026-09-17

> This document was drafted by the developer, not by a lawyer, and is not legal
> advice. It describes what the game actually does with data, verified against
> the source code.

## The short version

ChemGame does not collect anything about you. There is no analytics, no
telemetry, no crash reporting, and no advertising. The game contains no code
that sends information to the developer, and no account to sign in to. Nothing
you do in the game is reported anywhere.

Multiplayer and voice chat send data directly between players, never through any
server the developer operates.

## What the game does not do

- No analytics or telemetry of any kind.
- No crash or error reporting.
- No advertising, and no advertising identifiers.
- No accounts, no email address, no password, no sign-in.
- No sale or sharing of data with anyone, because none is collected.
- No tracking across other software or websites.

## Your identity in the game

The first time ChemGame runs, it generates a random identifier and stores it on
your computer. It is not linked to you, your email address, or your Steam
account, and it is never sent to the developer.

Your in-game display name is calculated from that identifier, producing a name
such as "Careful Beaker". The game has no name entry field. Your name is never
typed, stored as text, or transmitted: every player's computer calculates the
same name independently from the identifier.

## Multiplayer

Multiplayer sessions are hosted by one of the players. There is no dedicated
server, and the developer operates no infrastructure that your game connects to.
Sessions are limited to four players.

There are two ways to connect, and they differ in what other players can see:

**Over Steam.** Connections are routed through Valve's relay network. Other
players do not see your IP address. Matchmaking, invitations, and this relay are
handled by Steam under Valve's own privacy policy, which governs that part of
the connection.

**Direct or over a local network.** The joining player types the host's address.
In this mode your IP address is visible to the players you connect with, as it
necessarily is for any direct connection.

What travels between players is the state of the laboratory: containers and
their contents, equipment, crew, movement, and voice. There is no text chat in
ChemGame.

## Voice chat

Voice chat is push-to-talk. Your microphone is only sampled while you hold the
key, and is never listening otherwise.

Speech is sent to the player hosting the session, which decides who is close
enough to hear you and forwards it to them. **Voice is never recorded or written
to disk by the game.** It exists only in memory long enough to be played, and is
then discarded.

You can mute individual players, and choose which microphone the game uses, from
the settings screen.

Because the hosting player is another person's computer, the usual caution about
voice chat applies: treat anything you say as heard by the people in the
session. Only play with people you are comfortable talking to.

## What is stored on your computer

All of this stays on your machine. None of it is uploaded to the developer.

On Windows, these files are in `%LOCALAPPDATA%\ChemGame`. On Linux, they are in
`~/.local/share/ChemGame`.

| File | What it holds |
| --- | --- |
| `account.ron` | The random identifier described above. |
| `saves/` | Your saved games and campaign progress. |
| `settings.ron` | Video, audio, and key binding preferences, including which microphone device you selected. |
| `legal.ron` | A record that you accepted the agreement, so it is not shown again. |
| `last_host.txt` | The address of the last game you joined directly. Not written when connecting over Steam. |
| `netlog-host.txt`, `netlog-client.txt` | Connection diagnostics for troubleshooting: your random identifier, the address you connected to, and timing statistics. These contain no voice or message content, and are erased each time the game starts. |

You can delete any of these files. Deleting `saves/` erases your progress.
Deleting the others simply resets the game to a first-run state.

Saved games sync through Steam Cloud if you have it enabled. Your settings and
the files above do not.

## Children

ChemGame is not directed at children, and the developer knowingly collects no
information from anyone, of any age.

## Third parties

Steam is the only third party involved, and only when you use it. Valve handles
matchmaking, invitations, and the relay connection under its own privacy policy,
available at https://store.steampowered.com/privacy_agreement/.

If you run the game outside Steam, no third party is involved at all.

## Your rights

Data protection law gives people rights to access, correct, and delete personal
data held about them. The developer holds none, so there is nothing to request,
export, or erase. The data described above is on your own computer, under your
control, and you can delete it at any time.

## Changes

If a future version of ChemGame changes what it does with data, this policy will
be updated and shipped with that version.

## Contact

Questions about this policy can be sent to the developer through the store page
for ChemGame.
