# Cross-platform Steam Cloud setup

## Application paths

| Data | Windows | Native Linux / Deck |
| --- | --- | --- |
| User root | `%LOCALAPPDATA%\ChemGame` | `$XDG_DATA_HOME/ChemGame`, otherwise `$HOME/.local/share/ChemGame` |
| Cloud data | `<root>/saves` | `<root>/saves` |
| Local preferences | `<root>/settings.ron` | `<root>/settings.ron` |
| Remembered address | `<root>/last_host.txt` | `<root>/last_host.txt` |

Linux accepts only absolute, nonempty XDG/HOME paths and ignores LOCALAPPDATA.
`CHEMGAME_DATA_ROOT` is an absolute override for isolated tests. Steam Auto-Cloud
does not automatically follow that test override.

Startup imports legacy settings/addresses and preserves old files. Save migration
copies and validates before finalizing. Existing destinations and different signing
keys require explicit recovery; they are never silently merged. Preserve the
original tree and its `.integrity-key` together.

## Dashboard configuration

Create a separate Auto-Cloud rule for each row below, all using:

- Root: `WinAppDataLocal`
- Subdirectory: `ChemGame/saves`
- OS: **All OSes**

| Pattern | Recursive |
| --- | --- |
| `save.ron` | Yes |
| `save.ron.bak` | Yes |
| `progress.ron` | Yes |
| `progress.ron.bak` | Yes |
| `world.ron` | Yes |
| `world.ron.bak` | Yes |
| `campaign.ron` | No |
| `campaign.ron.bak` | No |
| `training.ron` | No |
| `account.ron` | No |
| `account.ron.bak` | No |
| `.integrity-key` | No |

Add a root override from `WinAppDataLocal` for Linux to `LinuxXdgDataHome`.
Leave Add/Replace Path empty and Replace Path disabled, keeping the existing
`ChemGame/saves` suffix. Verify the dashboard path previews.
Cross-platform overrides require the base rule's All OSes setting.
[Valve Auto-Cloud documentation](https://partner.steamgames.com/doc/features/cloud).

Use these explicit patterns rather than a recursive wildcard. Settings, bindings,
display preferences, server addresses, logs, temporary files, locks and migration
stages stay local. Synchronize the integrity key alongside signed files; a new key
does not validate old signatures.
Training progress and the persistent co-op account identity travel with the profile,
so a device change retains course completion and host-side ownership of player items.

Set a per-user quota from measured busy-career save sizes plus backups and multiple
slots. Keep developer testing enabled until the cross-platform round trip passes.

## Required round-trip test

1. Back up each existing save tree with its key before testing.
2. In Windows Steam, create progress, save and quit; wait for Cloud completion.
3. Install the same candidate on native Linux/Deck. Confirm slots/progress load,
   advance, save, quit and finish Cloud synchronization.
4. Return to Windows and verify the new progress and signed backups load.
5. Repeat with an absolute custom XDG_DATA_HOME visible to both Steam and the game.
6. Exercise offline changes/conflicts on both machines, a damaged primary with a
   valid backup, and a missing primary with a valid backup. Preserve conflicting
   trees and keys before selecting recovery.
7. Confirm changing resolution, UI scale, controls or join address on one device
   does not replace the other device's local preferences.
8. Record Steam build/snapshot IDs, operating systems, paths (without private
   account data), scenario and outcome in the implementation plan.

For developer-only rules, Steam console `testappcloudpaths 5103230` allows testing
configured paths; reset with `testappcloudpaths 0` after the test.
[Valve pre-release testing](https://partner.steamgames.com/doc/features/cloud).

Dynamic Cloud Sync during an already running suspended session is not implemented;
do not enable that capability based on ordinary launch/exit Auto-Cloud tests.
Native Linux and Proton use different application paths and require separate runs.

Status: rules documented; dashboard publication and device round-trip evidence pending.
