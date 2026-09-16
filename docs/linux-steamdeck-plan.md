# Linux and Steam Deck implementation plan

Status: approved; implementation in progress. Updated: 2026-09-15.

This is the authoritative handoff. Checked, crossed-out items are complete only
with the evidence recorded here. Compilation, packaging, uploading, installation
and human gameplay acceptance are separate claims.

## Confirmed decisions

- Ship native Windows and x86_64 Linux on Steam; complete Deck controller support.
- Local builds/uploads only. No GitHub Actions. Public/default promotion is manual.
- Bare `tools/release-steam.ps1` builds/tests/audits both platforms from one frozen
  snapshot of current inputs, including uncommitted edits, then uploads both to
  `candidate`. Never silently skip Linux or reuse a stale stage.
- Ubuntu/WSL2 with rootless Podman and the official Steam Runtime 4 SDK. Pin the
  tested image digest and Rust version; Linux sources/caches/staging stay on Linux.
- Steam Input first, Bevy fallback, one active local controller; keyboard/mouse stay.
- UiScale with targeted layout fixes, default 1.0. No bulk font-constant migration.
- Real Deck acceptance uses a tester or borrowed device. Only Valve awards Verified.
- Preserve unrelated work. No commits unless requested.
- CHEMGAME_ASSET_KEY stays in process environments only: never source, command
  arguments, logs, container images, source snapshots or release reports.

## 0. ~~Environment~~

- [x] ~~Inspect Windows and WSL prerequisites.~~ WSL default version 2, initially no
  registered distro; Windows Rust 1.97.0. Installed SDK contains Linux library and
  Linux SteamCMD. User also installed Canonical Ubuntu through Microsoft Store.
- [x] ~~Finish Ubuntu registration/normal-user setup; verify WSL2 boots and OS version.~~
  Ubuntu 26.04.1 LTS boots; dedicated non-root `chemgame` build user (UID 1000).
- [x] ~~Install rootless Podman and resolve official SDK digest.~~ Podman reports
  rootless=true. SDK 4.0.20260805.254769 pulled successfully; digest recorded in
  `release/linux-build.json`.
- [x] ~~Verify pinned Rust and native dependency prerequisites inside the SDK.~~
  Rust 1.97.0 installed and verified; cc/c++/CMake/pkg-config/readelf/ldd and
  ALSA/libudev/X11/xkbcommon/Wayland development packages verified. Bootstrap
  is in `tools/setup-linux-build.sh` and `tools/linux-container-build.sh`.
  Linux SteamCMD's 32-bit loader and libraries also resolve in Ubuntu.
- [x] ~~Remove machine-specific SDK default; preserve local Windows SDK setup and
  use a Linux SDK mount path.~~ The existing Cargo config is ignored, not tracked.
  Release setup reads ignored `tools/release.local.psd1`; ordinary Cargo commands
  still need STEAM_SDK_LOCATION in their environment. No target-specific env table.

## 1. Linux platform foundation

- [x] ~~Replace six packer Windows separator substitutions; preserve normalized keys.~~
  The native packer builds and verifies the same protected entries.
- [ ] Complete runtime reference coverage on case-sensitive storage beyond the
  successful native packaged startup; pack classification alone is insufficient.
- [x] ~~Target OS/architecture selects Steam redistributable; Linux `$ORIGIN` rpath.~~
  Linked native executable inspected with readelf and ldd inside the SDK.
- [x] ~~Link and audit a preliminary native Linux packed package.~~ SDK build finished
  in 15m52s. All three packs verified, 68 public sounds derived from the manifest,
  74 staged files audited; ELF64/x86_64 and executable permission checked. `readelf`
  confirms `$ORIGIN`; `ldd` inside SDK has no missing dependencies. This used a
  temporary test key and explicit SkipTests, not the final shipping inputs.
- [x] ~~Packed assets resolve beside executable, ignoring development env/CWD.~~
  Implemented in the packed reader; clean-install startup remains a separate gate.
- [ ] Link packed releases on both platforms; validate windowing/controller/audio,
  CMake/Opus and patched networking dependencies in SDK. Verify ELF permissions and
  dependency resolution. Cargo check alone is insufficient.

### Data paths and migration

- [x] ~~Implement OS-aware data_root and absolute test override.~~ Windows retains
  Local AppData; Linux uses absolute XDG_DATA_HOME or HOME/.local/share and ignores
  LOCALAPPDATA. Missing roots fail visibly; injected resolver tests pass on Windows.
- [x] ~~Pure resolver tests use injected values, not racing process-wide env edits.~~
  Seven Windows-run storage tests pass, including XDG/override, signed migration,
  valid-backup preservation and interrupted local-preference import.
- [x] ~~Logs use data_root directly. Settings and remembered host move outside Cloud
  saves; import legacy values once.~~ Windows workspace tests pass.
- [x] ~~Migrate before settings loading and save/key creation: copy to staging,
  validate/finalize, preserve originals/backups/.integrity-key, retry interruptions.
  Never overwrite populated destinations or merge different signing keys; report
  conflicts for recovery rather than trusting destination existence.~~
  Signed tree/flat imports, backup-only recovery and interrupted preference imports
  pass automated tests. Cloud conflict recovery still needs device acceptance.

## 2. One-command release pipeline

| Invocation | Required behavior |
| --- | --- |
| No arguments | Build/test/audit/upload Windows and Linux |
| -PackageOnly | Build/test/audit; no Steam login or upload |
| -Platform Windows | Explicit Windows-only operation, existing Windows SteamCMD |
| -Platform Linux | Explicit Linux-only operation |
| -SkipTests | Explicit override, recorded in report |
| -WslDistribution Ubuntu | Distro selection; Ubuntu default |

- [x] ~~Implement selected-platform prerequisite and upload-ID checks.~~ App 5103230,
  Windows depot 5103231. Missing dependency/SDK and invalid-ID regression tests pass.
  Package-only needs no IDs/credentials.
- [ ] Obtain and configure the real Linux depot ID. Steamworks requires sign-in in
  the available browser; no depot or launch settings have been changed.
- [x] ~~Snapshot sources/crates, Cargo manifests/lock, config/tooling, credits and
  required assets, including required ignored/untracked inputs. Exclude secrets,
  caches/stages and unrelated authoring data. Hash inputs/record HEAD and changes;
  abort if input changes during capture. Later edits cannot affect either build.~~
  Frozen-input and concurrent-edit regression tests pass on Windows and Linux.
- [x] ~~Lock releases against shared-stage races; retain independent incremental caches.~~
  Unique retained run directories and an exclusive Windows release lock are in use.
- [ ] Shared asset-manifest packaging/audits; one pack set for both depots verified
  with Linux reader. Exact required/missing/extra files, hashes and classification;
  public sound count derives from manifest, no duplicated fixed count.
- [ ] Stage platform executable/library, packs, public sounds, credits and explicit
  Steam Input configs. Guard cleanup paths, directory boundaries and links.
- [ ] Combined/Linux upload runs Linux SteamCMD through WSL from Linux staging;
  copy/hash-check Windows package. One app VDF with selected depots; SteamCMD starts
  only after all selected builds/audits pass. Preserve interactive/cached login,
  record confirmed build ID/outcome. Do not infer success from process startup.
- [ ] Configure Linux launch/runtime/package entitlements and verify Steam install.

## 3. Shared actions and Steam Input prototype

- [x] ~~Implement Digital Actions plus LocalInputFrame (distinct from player MoveIntent).~~
  Includes movement, mouse displacement and look rate. Gameplay/hotbar/wheel/voice/UI
  actions, scrolling, adjustments and inspection rotation flow through one layer.
- [x] ~~Version settings with field-presence-aware legacy migration.~~ Migration keeps
  explicit bindings. Preserve fractional stick input/unit cap, shared prediction/
  send intent/resend cadence, held voice with handset priority, delta-scaled stick
  look and unscaled mouse displacement.
- [x] ~~Order InputSystems -> playtest clear/inject -> context/sample -> consumers.~~
  Ordering test passes; rendered tutorial records every objective through completion.
- [x] ~~Context from app/pause/mode/edit/rebind state; consume edges once, prevent modal
  close click-through. Real-time UI repeat; release state on focus/controller loss
  and blocking overlays.~~ Focus, modal consumption and source-change tests pass;
  real overlay/controller reconnect acceptance remains open.
- [x] ~~Implement Steam init/shutdown once, ordered polling, IGA manifest/default configs,
  Steam-authoritative remapping/binding panel. Suppress Bevy contribution while
  Steam owns controller.~~ Synthetic handover/reconnect tests pass.
- [ ] Validate Steam Input manifest/config imports and actual controller behavior
  through Windows Steam and Deck, including handover and reconnect.
- [x] ~~Count-returning enumeration avoids locked wrapper's shrink_to length bug.~~
  Adapter uses a fixed capacity slice and the returned count.
- [x] ~~Implement action-origin glyph refresh, dedicated bounded PNG loader and text fallback.~~
- [ ] Validate glyphs and remapping through Windows Steam and Deck.
- [x] ~~Controller instruction labels: tutorial HUD, world callouts and textbook
  now use controller origins, including remapped actions and wheel-only commands.
  Hotbar and pause/back instructions were tokenized.~~ All 1,727 Windows game tests
  pass, including remapped labels and wheel-only instructions. A rendered tutorial
  with a synthetic fallback controller completed every objective at 1280x800/150%;
  screenshots show controller instructions and a readable prompt bar. A refreshed
  combined packed build is still required for this last change.

| Control | Roaming | Panels |
| --- | --- | --- |
| Left/right stick | Move/look | Navigate/scroll, rotate in inspection |
| A/B | Interact/Back | Confirm/Back |
| X/Y | Inspect/wheel | Explicitly displayed contextual actions |
| View/Menu | Book/pause | Book or parent/pause |
| D-pad | Four hotbar slots | Navigate/adjust |
| Left stick click | Sprint | Unassigned |
| Left/right trigger | Proximity/handset voice | Non-editing gameplay contexts |
| Shoulders | Unassigned | Previous/next tab |

- [x] ~~Wheel offers crew/label/drop/drink/apply; highlight never executes and
  confirmation emits exactly one action.~~ Headless interaction and draw tests pass.
  Real controller acceptance remains pending. Gyro/trackpad/rear buttons are optional.

## 4. Complete controller UI, text and presentation

- [x] ~~Extract shared menu navigation but retain menu-specific state gates. Active
  scope/visible focus/disabled and hidden skipping/restoration/auto-scroll/rebuilds.~~
  Scope tests and rendered tutorial pass. Focus uses authored child order, including
  panels rebuilt with recycled entity IDs.
- [x] ~~Per-control activation edges replace hard mouse gates; mouse recapture remains
  separate. Thermostat stepping and inspection rotation. Focus tooltips anchor to
  control without requiring cursor. Inventory retains discrete transfer actions.~~
  Controller device checks are recorded separately in the coverage checklist.
- [x] ~~Implement four-field shared text adapter: label, packaging label, join address,
  textbook search.~~
  Preserves validation/limits; Unicode-safe editing, submit/cancel, stale
  callback rejection and gameplay suppression. Steam OSK plus basic fallback OSK.
  Unicode and stale-generation tests pass. Live Steam/Deck keyboard acceptance pending.
- [x] ~~Persist local UiScale, add 1280x800, repair enlarged-layout overflow and
  pointer scaling.~~ Final 150% tutorial run and screenshot review pass. No global
  pixel-art filtering change was needed in the reviewed layouts.
- [ ] Complete handheld readability and filtering review across all coverage rows.
- [x] ~~Create screen-by-screen implementation and acceptance checklist.~~ See
  [controller coverage](controller-coverage.md). Human controller runs remain open.

## 5. Cloud, documentation and acceptance

- [ ] All OSes base Cloud rules with LinuxXdgDataHome override; explicit save,
  progress/world/campaign/backup/.integrity-key patterns exclude preferences,
  last host, temporary files and logs. Hardware/bindings remain local.
- [x] ~~Update release/Cloud guides and stale launch-plan statements.~~ Guides now
  describe both platforms, explicit Cloud patterns and local-only releases.
  LAUNCH_PLAN.md is an existing ignored local document; it was corrected in place.
- [ ] Automated tests: changing snapshot inputs/stale stages/missing dependencies,
  IDs/files/extra files/failure before upload/spaces/case/modes; data-root/migration,
  bindings/analog/send agreement/ordering/consumption/reconnect/tooltips/Unicode.
- [ ] Targeted tests during work, workspace tests on both OSes at integration gates,
  formatting/lint checks and inspection of linked final release executables.
- [ ] Clean Steam installs without repo/SDK; controller-only launch -> chemistry ->
  label -> delivery -> save -> quit -> reload; remaps/glyphs/OSK/readability.
- [ ] Separate native/Proton evidence; busy station 800p initially stable 30 fps,
  Windows/Linux host/client voice/reconnect, overlay/focus/suspend/docking/audio.
- [ ] Windows -> Linux/Deck -> Windows Cloud round-trip, custom XDG, conflicts/backups.
- [ ] Tester evidence records snapshot/build IDs, hardware, settings and scenario.
  WSL graphical smoke tests depend on installed stack and do not prove Deck readiness.

## Current automated and rendered evidence

- Windows workspace gate: all binaries/suites passed; 1,724 game tests plus crate,
  integration and doc tests. Log: `target/linux-plan-windows-tests.log`.
- New tests cover shared Unicode editing/stale OSK callbacks, ordered injected
  input, action consumption, wheel highlight/confirmation, scoped focus/disabled
  and hidden skipping/modal focus restoration, and signed flat-save backup import.
- Rendered Windows tutorial passed all objectives at 1280x720: chemistry,
  packaging, inspection and delivery advanced through real handlers. Evidence:
  `target/platform-evidence/windows-tutorial-1280x720`. This is automated rendered
  evidence, not controller-only or human acceptance. Steam/microphone unavailable
  in sandbox; no voice or Steam Input success claimed from it.
- Clippy workspace/all-targets exited 0; existing repository warnings remain.
  Final log: `target/linux-plan-final-clippy.log`. Final changed-file rustfmt and
  diff whitespace checks also pass. This is not a warning-free clippy result.
- Latest Windows game gate: 1,726 passed, including reconnect/focus-release and
  fractional movement prediction/send/resend agreement. Log:
  `target/linux-plan-windows-final-tests.log`.
- Linux workspace tests passed in the SDK from snapshot
  `a984cf56cb17ad2aae260fe3c16a956d5e2799e0460f36f9221053a9c9528301`.
  This snapshot predates the last security-dialogue/tab-navigation adjustments.
- A preliminary native packed executable started through WSLg from `/tmp`, without
  BEVY_ASSET_ROOT or CARGO_MANIFEST_DIR, for a bounded 25-second smoke check. No asset
  path errors or game panic appeared. WSLg used software rendering; Steam/audio were
  unavailable and a desktop portal timed out. Exit 124 is the harness timeout, not
  a completed gameplay scenario. Log: `target/linux-plan-native-smoke.log`.
- 1280x800 at UI scale 1.5: tutorial again completed every objective. Screenshots
  are under `target/platform-evidence/windows-tutorial-1280x800-scale150`.
  Review prompted authored-order focus restoration and an opaque textbook backdrop;
  the refreshed run passed and screenshots were inspected. Final evidence is in
  `target/platform-evidence/windows-final-1280x800-scale150`, with log
  `target/linux-plan-final-scaled.log`.
- Literal asset-reference audit: 290 references checked, no filename-case mismatch.
  Four missing paths are verified fixtures inside asset_pack_format's test module.
  Dynamic paths and map materials still require runtime coverage. Report:
  `target/linux-plan-asset-reference-audit.json`.

## Handoff checkpoint

- Current step: controller-aware instruction labels, final combined packages and
  packaged startup checks. Scaled
  rendered checks and controller edge-case tests passed. Implemented Steam integration
  still requires live controller/Steam acceptance.
- Initial working tree: only untracked `.claude/`; preserve it. HEAD is now
  `5d0b026` (assets), after `126021b`; unrelated asset work is preserved.
- Environment: Ubuntu registration, Podman setup and SDK pull all finished exit 0.
  WSL calls require an elevated sandbox execution context; run as `chemgame` with
  `XDG_RUNTIME_DIR=/run/user/1000` and Podman `--cgroup-manager=cgroupfs`.
- Implemented, awaiting integration: portable packer plus verified inventories,
  target-specific Steam library/rpath, executable-relative packs, data-root resolver,
  migration/key checks, and shared Python snapshot/stage/audit/VDF support.
- Local SDK path is preserved in ignored `tools/release.local.psd1`; the ignored
  Cargo config no longer contains the machine path. Dot-source
  `tools/development-env.ps1` for ordinary Cargo commands.
- Discovered a pre-existing plaintext asset key in tracked `release.txt`. Its local
  value is now preserved in Windows DPAPI-encrypted storage outside the repo at
  `%LOCALAPPDATA%/ChemGameBuild/asset-key.dpapi`, verified by round trip, and removed
  from the checklist. `tools/asset-key.ps1` loads it only into the release process.
  Git history still contains the old value; no history rewrite or key rotation was
  performed. Never print it or include it in snapshot/report/command arguments.
- Validation: Windows `cargo check --workspace --tests --locked` passed; six storage
  tests passed; `cargo check --bin pack-assets --offline` passed. Known unrelated
  dead-code warnings remain. Preliminary native link/package now passed, below.
  No actual upload, clean Steam install or device acceptance has occurred.
- Shared release tests: Windows 8 passed, 1 Linux-only skip; Linux all 9 passed.
  They cover frozen untracked assets, source changes during capture, stale/missing/
  extra stages, malformed binaries, IDs, traversal, case, modes and upload evidence.
  The fake build ID used by the unit test is not an actual Steam upload.
- Release runner now defaults to Both, uses a lock and unique run directories,
  and executes snapshot tooling for Windows plus a rootless WSL container helper.
  Linux setup and first Linux-only package build completed (session 46008, exit 0),
  snapshot `29918d85df9ae8988db1226ef481fa440f162167f9c63c33c33951de2a8d5179`.
  This preliminary run uses a temporary process-only key and explicit SkipTests;
  it must not be uploaded or described as a final candidate. Integration runs remain.
- Run directory: `target/steam/runs/20260915-112941-6b2f8072eb`; Linux artifacts under
  `/home/chemgame/.local/share/chemgame-release/runs/20260915-112941-6b2f8072eb`.
- Latest complete Windows workspace gate includes 1,724 passing game tests.
  Final small controller/UI changes made afterwards need the final integration rerun.
- Only changed files should be formatted: the baseline contains
  unrelated formatting deviations, which were preserved.
- Implemented input code compiles: action edges/consumption, shared movement/look,
  gameplay/hotbar/voice consumers, Steam lifecycle/count enumeration/overlay polling,
  fallback controller selection, explicit test-injection ordering, settings version
  and UiScale. Dedicated bounded PNG glyph loader/text fallback, live origin refresh,
  Steam binding-panel button, action wheel and four-field text adapter are implemented.
  Text adapter implements Unicode editing, retained Steam OSK callbacks with generation
  rejection, and a basic fallback keyboard; targeted Unicode/generation tests passed.
  Bundled manifests/configs are generated from the SDK format,
  but have not been validated through Steam on a connected controller.
- Navigation conversion compiles: shared PreUpdate navigation, active scope,
  focus restoration, per-control activation, thermostat stepping, inspection rotation
  and cursor-independent focus tooltips. Full game startup/tutorial now passed.
  Scope fixes also cover book/crew root layering; shoulder tabs and security dialogue
  activation were connected. Check final tests and enlarged-layout screenshots.
- Active work: combined package-only run (session 36484), log
  `target/linux-plan-combined-package.log`, run
  `target/steam/runs/20260915-124147-f8edc6012b`, snapshot
  `9729aae1eef55e9c8ce0d4f93fccf4b22797d3a75f720c88be02455117a59bfe`.
  Uses the established asset key, default tests (not SkipTests), isolated test data,
  and no upload. Prior combined attempts were interrupted for final fixes and are
  not successful package evidence. Windows caches are retained.
  Windows packed stage is complete (82 files); Windows and Linux workspace tests
  each passed 1,726 game tests plus all supporting suites. Linux linking continues.
  This snapshot predates the newly corrected controller instruction labels.
- Refreshed development build finished (session 93628, exit 0), log
  `target/linux-plan-windows-build.log`. Final enlarged-layout tutorial passed
  (session 9353, exit 0); screenshots and results are archived above.
- Final clippy run completed (session 90634, exit 0), log
  `target/linux-plan-final-clippy.log`. Changed-file formatting and whitespace pass.
- Controller-instruction game tests passed (session 78657, exit 0; 1,727 tests), log
  `target/linux-plan-controller-instructions-tests.log`. Changes affect
  local_input/{steam,presentation}.rs, textbook.rs, tutorial/{ui,guidance}.rs,
  and the textbook/training RON data. Rebuild final packages from a new snapshot
  after these tests; do not label the previous snapshot as final code evidence.
- Updated development build completed (session 98297, exit 0), log
  `target/linux-plan-controller-instructions-build.log`. Isolated 1280x800/150%
  tutorial with `--tutorial-playtest --controller-hints-playtest` passed (session
  28002, exit 0). Inspected screenshots/results:
  `target/platform-evidence/windows-controller-instructions-1280x800-scale150`.
  The second flag adds a synthetic fallback controller for presentation checks,
  not a Steam controller or human acceptance run. Clippy also passed after this
  change, log `target/linux-plan-instructions-clippy.log` (warnings remain).
- Windows packed startup from a separate working directory and without development
  asset overrides stayed alive for 25 seconds, then the harness stopped it. No asset
  error or panic; Steam unavailable and a TrenchBroom configuration write was denied.
  Logs: `target/packed-windows-smoke/{stdout,stderr}.log`. This used snapshot 9729aae1.
- External configuration still needed: actual Linux depot ID. Established asset-key
  source is now resolved. No upload until real depot configuration/audits succeed.
- All human acceptance is pending. The instruction-label fix was made after the
  active package snapshot and still needs integration; other later edits are docs.
- The refreshed combined package-only command was queued (session 66450) but did
  **not** run: its wrapper waited on a console completion message that never
  appeared. No refreshed run exists. The queue is not pending — it stopped.
- Verified 2026-09-15, independently of the session logs, by inspecting artifacts:
  - Combined run `20260915-124147-f8edc6012b` **did** complete both stages.
    Windows 82 files (`platform: Windows`) under `target/steam/runs/<id>/`;
    Linux 82 files (`platform: Linux`) under
    `/home/chemgame/.local/share/chemgame-release/runs/<id>/`. Both carry
    snapshot `9729aae1eef55e9c` and git HEAD `5d0b026a`; neither skipped tests.
    The earlier "Linux linking continues" note above is superseded — it finished.
  - Linux executable is a real x86-64 PIE ELF, stripped, `RUNPATH: [$ORIGIN]`,
    mode 755, with `libsteam_api.so` staged beside it.
  - Windows `cargo test --workspace`: 1,932 passed, 0 failed.
    `tools/test_release_support.py`: 9 run, 8 passed, 1 Linux-only skip.
  - `target/steam/release.lock` is a stale zero-byte file from the interrupted
    session. It holds no OS lock (the script uses `FileShare::None` and disposes
    on exit) and no release process is running, so the next run reopens it
    normally. Do not delete it as a fix; it is inert.
  - **Caveat that still stands:** this snapshot predates the corrected controller
    instruction labels, so it is package evidence, not final code evidence. A new
    snapshot is still required before any upload.
- Remaining blockers, in order: (1) rerun the combined package from a snapshot
  that includes the instruction-label fix; (2) obtain the real Linux depot ID;
  (3) upload to `candidate`; (4) clean-install and device acceptance. Nothing in
  (1)-(3) needs a Deck; only (4) does.
- Update this checkpoint and cross off validated items after each completed stage.

## References

- [Valve runtime](https://github.com/ValveSoftware/steam-runtime)
- [SteamPipe](https://partner.steamgames.com/doc/sdk/uploading)
- [Cloud](https://partner.steamgames.com/doc/features/cloud)
- [Steam Input](https://partner.steamgames.com/doc/api/ISteamInput)
- [Compatibility](https://partner.steamgames.com/doc/steamhardware/compat)
