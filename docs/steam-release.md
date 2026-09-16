# Windows and Linux Steam releases

The local release command builds selected platforms from one frozen copy of the
current release inputs, tests them, audits exact depot contents, then uploads one
app build to `candidate`. Public/default promotion stays manual.

Implementation and acceptance status: [Linux and Deck plan](linux-steamdeck-plan.md).
A successful package build does not prove clean Steam installation or Deck performance.

## One-time Windows setup

1. Install Rust 1.97.0, CMake, Python 3.10+ and the Steamworks SDK.
2. Create ignored `tools/release.local.psd1`:

   ```powershell
   @{
       SteamSdkLocation = 'C:\Steam SDK'
       Python = 'C:\Python312\python.exe'
       # LinuxDepotId = 'the actual depot ID assigned in Steamworks'
   }
   ```

   `STEAM_SDK_LOCATION` and `CHEMGAME_LINUX_DEPOT_ID` process variables take
   precedence. Do not put passwords or an asset key in this configuration.
   For ordinary Cargo work, dot-source `. .\tools\development-env.ps1`.

3. Preserve the established 32-byte asset key. To store a key without displaying
   it or putting it in command arguments, run:

   ```powershell
   . .\tools\asset-key.ps1 -Save
   ```

   The hidden prompt accepts 64 hexadecimal characters. The local copy is encrypted
   with Windows DPAPI under `%LOCALAPPDATA%\ChemGameBuild\asset-key.dpapi`, outside
   the repository. This is tied to the current Windows user; keep an independent
   protected backup. The release command decrypts it only into its process environment
   and restores the previous environment afterwards. An already supplied
   `CHEMGAME_ASSET_KEY` takes precedence.

   On this machine the previous key was migrated from the old tracked checklist.
   Removing that plaintext does not remove it from Git history. Changing a shipping
   key requires replacing the executable and all packs together.

4. Set `STEAM_USERNAME` or answer the release prompt. SteamCMD keeps its normal
   interactive password/Steam Guard and cached authentication.
5. Create the `candidate` branch in Steamworks. App ID is `5103230`; Windows depot
   is `5103231`. Obtain the actual Linux depot ID and configure it locally.
   Upload preflight rejects absent/invalid Linux IDs. Package-only needs neither
   configured depot IDs nor a Steam account.

## One-time Ubuntu/WSL2 setup

Install Canonical Ubuntu, launch it once, then verify `wsl --list --verbose`
reports version 2. From this repository run:

```powershell
wsl -d Ubuntu -u root -- bash /mnt/c/Users/William/Documents/ChemGame/tools/setup-linux-build.sh
```

Adapt that path on another machine. The bootstrap installs Podman and creates a
dedicated unprivileged `chemgame` build user without changing the interactive
Ubuntu default user. Pull the exact image named in `release/linux-build.json`:

```powershell
$Image = (Get-Content release/linux-build.json -Raw | ConvertFrom-Json).image
wsl -d Ubuntu -u chemgame -- env XDG_RUNTIME_DIR=/run/user/1000 podman --cgroup-manager=cgroupfs pull $Image
```

The first release installs pinned Rust inside the container caches. Compiler,
CMake, audio/controller/windowing development prerequisites are checked inside
the SDK before Windows compilation begins. The SDK is mounted at `/steam-sdk`.
Linux sources, caches and stages remain below the build user's Linux home.
Select the corresponding Steam Linux Runtime 4 in Steamworks.
[Valve runtime guidance](https://github.com/ValveSoftware/steam-runtime).

## Commands

| Command | Behavior |
| --- | --- |
| `.\tools\release-steam.ps1` | Both platforms, tests/audits, one candidate upload |
| `.\tools\release-steam.ps1 -PackageOnly` | Both platforms, tests/audits, no login or upload |
| `-Platform Windows` | Explicit Windows-only build; Windows SteamCMD |
| `-Platform Linux` | Explicit Linux-only build; Linux SteamCMD through WSL |
| `-WslDistribution Ubuntu` | Select distribution |
| `-SkipTests` | Explicit override recorded in package reports |

A missing Linux dependency fails a combined release. There is no automatic
Windows-only substitution.

## Snapshot, stages and evidence

A lock prevents concurrent releases from this checkout. Every run has a unique
directory under `target/steam/runs/<run-id>`. Both platforms compile from the same
verified snapshot of sources, crates, configuration, release tools, credits and
asset inputs, including required untracked/ignored assets. Changes during capture
abort it. Later edits cannot change the captured inputs.

Windows cache: `target/steam-cache/windows`.
Linux cache: `~/.cache/chemgame`.
Linux run/stages: `~/.local/share/chemgame-release/runs/<run-id>`.

Stages contain the platform executable and Steam library, CREDITS.md, three
encrypted packs, manifest-derived public sounds and explicitly approved
`steam-input/` files. `release/assets.ron` controls asset classification.
`release/steam-input-files.json` approves controller configuration files.
The Windows-generated pack set is copied unchanged and verified with the Linux
reader. Linux-only releases generate it in the container.

Inventories, snapshot hashes, ELF dependency evidence and upload results sit
beside content directories, never inside the depots. Audits reject missing,
extra, changed or linked files, the wrong executable architecture, incorrect
Linux permissions and mismatched snapshots. Unique runs are retained for diagnosis;
the scripts do not recursively erase old staging directories.

SteamCMD runs only after all selected audits pass. Combined/Linux uploads use
Linux SteamCMD and Linux staging, with the Windows package hash-checked after
copy. A zero exit code alone is insufficient: upload confirmation must include
the Steam build ID in fresh build output. Unconfirmed results fail visibly;
inspect Steamworks before retrying an uncertain upload.
[SteamPipe](https://partner.steamgames.com/doc/sdk/uploading).

## Steamworks and acceptance

Before installation tests, associate both depots with the test package, set
Windows and Linux launch executables for their respective OSes, select the Linux
runtime, publish controller configurations and configure
[Cloud rules](steam-cloud.md). These dashboard steps remain external acceptance
work until recorded in the plan.

Install `candidate` from Steam on clean Windows and native Linux/Deck, without
a repository or SDK. Verify startup, controller-only chemistry/label/delivery,
save/reload, remapping/glyphs/keyboard, voice/co-op and Cloud. Record native and
Proton runs separately. Use the full checklist in the implementation plan before
manual public promotion.

Encrypted packs deter casual browsing; they do not make client-held keys
unextractable. Public sounds and credits remain readable.
