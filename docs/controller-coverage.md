# Controller and handheld acceptance checklist

Implementation evidence and device acceptance are separate columns. A code path
or synthetic input test does not establish Steam Input, Deck or Proton behavior.

## Coverage

| Screen or interaction | Implemented route | Automated/rendered evidence | Human controller check |
| --- | --- | --- | --- |
| Launch, Solo/Host, save selection | Shared directional focus and Confirm | Menu tests | Pending |
| Campaign and new-save choices | Existing buttons through shared navigation | Menu tests | Pending |
| Save deletion confirmation | Highest active scope; restore parent focus | Scope/restoration tests | Pending |
| Multiplayer, lobby, join errors | Shared buttons and Back | Menu/network tests | Pending |
| Join address | Shared text editor; Steam or fallback keyboard | Unicode/callback tests | Pending |
| Pause, settings and credits | Scoped focus, scrolling, slider steps, Back | Settings/navigation tests | Pending |
| Keyboard rebinding | Preserve old bindings; Back cancels capture | Settings migration tests | Pending |
| Steam controller remapping | Steam binding panel; action origins refresh | Compiles; needs Steam | Pending |
| Machine panels and inventory | Per-control Confirm; discrete transfers | Chemistry tutorial completes | Pending |
| Thermostat | Focus slider; left/right changes target | Existing temperature contracts; live step check pending | Pending |
| Recipe categories and filters | Shoulder tabs, directional focus, page buttons | Shared navigation and book tests | Pending |
| Crew directory and shops | Department tabs, resident/action buttons | Existing crew/menu tests | Pending |
| Bookmarks | Book action and wheel Crew entry | Tutorial book use | Pending |
| Order dialogue and tutorials | Shared scoped buttons | Rendered tutorial objectives advance | Pending |
| Security case dialogue | Per-control activation replaces mouse-only gate | Existing case tests; live controller check pending | Pending |
| Inspection | Roaming Inspect; right stick rotates; Back | Tutorial inspect plus bounds tests | Pending |
| Container label | Shared editor, validation and submit/cancel | Unicode tests | Pending |
| Packaging label | Same editor with existing length limit | Unicode and packaging tests | Pending |
| Textbook search | Same editor; gameplay shortcuts suppressed | Textbook/editor tests | Pending |
| Action wheel | Highlight only; Confirm executes crew/label/drop/drink/apply | Wheel action/draw tests | Pending |
| Explanatory tooltips | Focus anchor; badges can receive focus | Cursor-free tooltip tests | Pending |
| Error, ending and evacuation screens | Shared buttons; evacuation Back gate retained | Existing ending/menu tests | Pending |
| Voice and handset | Held actions; handset priority | Existing voice/input tests | Pending |
| Scaled layouts | UiScale; 1280x800; overflow and pointer repairs | Rendered tutorial at 150%; screenshots inspected | Pending |

Check all rows again after a dynamically rebuilt panel, a controller disconnect,
a Steam overlay, and focus loss. A closing activation must never reach another
control or the world beneath it. Test the fallback keyboard without Steam as well
as Steam's keyboard while launched through Steam.

## Build evidence

Package-only evidence, not device acceptance. Every row above stays Pending
until a human runs it on hardware.

| Item | Result |
| --- | --- |
| Snapshot | `9729aae1eef55e9c`, git HEAD `5d0b026a` (dirty inputs: yes) |
| Windows stage | 82 files, `platform: Windows`, tests not skipped |
| Linux stage | 82 files, `platform: Linux`, tests not skipped |
| Linux executable | x86-64 PIE ELF, stripped, `RUNPATH: [$ORIGIN]`, mode 755 |
| Workspace tests | 1932 passed, 0 failed (Windows host) |
| Release-support tests | 9 run, 8 passed, 1 skipped (Linux-only contract) |

Both stages come from the same snapshot, which is the property that keeps the
two depots version-matched in one app build. The Linux stage is staged on the
WSL filesystem under `~chemgame/.local/share/chemgame-release/runs/<id>/`, not
under the repository's `target/steam/runs/` — look there before concluding a
Linux build did not happen.

Not yet done: no upload has been performed, and no run has executed either
binary. A staged ELF with a correct RUNPATH is not a launched game.

## Hardware runs

Create a separate record for Windows Steam, native Linux/Deck, and Proton:

- Snapshot ID:
- Steam build ID:
- Hardware / OS / native or Proton:
- Controller and Steam layout:
- Resolution / UI scale / graphics / audio device:
- Clean Steam installation, without repository or SDK:
- Controller-only launch -> chemistry -> label -> delivery -> save -> quit -> reload:
- Remap, correct glyphs, keyboard, tooltip and readable text results:
- Busy station frame times at 1280x800, initially targeting stable 30 fps:
- Host and client roles, voice/handset, disconnect/rejoin:
- Overlay, focus loss, suspend/resume, docking and audio-device changes:
- Cloud Windows -> native Linux/Deck -> Windows, backups and offline conflicts:
- Tester, date, observed failures and recovery steps:

Do not mark a row passed solely because a process exited zero. Record the completed
scenario and visible outcome. Only Valve can award Deck Verified status.
