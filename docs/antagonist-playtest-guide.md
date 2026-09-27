# Antagonist playtest evidence

For a repeatable Blob rendering check after collecting any live logs, run `cargo run -- --solo --asset-tour target/blob-review --blob-tour`. This disposable no-save tour stages young and established sites on the real map and captures lower-tunnel, stair, wall/ceiling and Medical-door views, followed by early/late fade and cleared views using the production Blob dressing systems. Death states are staged for this art check. It checks asset placement, visibility and fading; it does not establish encounter timing, interaction or co-op acceptance.

The painted infestation should cover surfaces with irregular goo pools and branching pixel-art growth. Destroy its supplying core or sever a branch and watch the associated paint fade in place over about eight seconds. It should not suddenly disappear, shrink into a straight stripe, or make a still-connected branch vanish. Check the remaining physical mounds separately from the flat painted growth.

Leave a core/colony established for 30, 75 and 150 seconds and compare its footprint: pools should widen, additional offshoots should appear and lower-tunnel growth should climb the surrounding walls. Reload partway through this wait; coverage age should be retained. The debug visual tour stages young and fully established territory for comparison, followed by staged death/fade views.

Use a fresh debug-forced save for each antagonist and record the save slot, build, and whether the player already knows the game. The live `cultlog.txt`, `spylog.txt`, `bloblog.txt`, `rogueailog.txt`, and `changelinglog.txt` are written beside the `saves/` directory in the ChemGame data root. Cult has its existing detailed log; the other four use comparable `EVENT` changes and 20-second `SNAP` lines. Every line identifies `Module` (replacement) or `Legacy` (old arc). The Blob replacement is available in a debug-forced chemist save; AI and Changeling currently log only shared campaign state.

For the revised Spy pacing, use an updated executable and a **new** forced Spy save. A save already showing `PlotSucceeded` cannot replay the theft. In the new run, note when a crew member first reports the clamp and when someone hears the relay, whether those hints were enough to work out what to do, and how much usable response time remains after each.

For Blob, use a **new** debug-forced chemist Blob save. Each run picks one of four spawns at random: A (lower tunnel under Service, up the south stair), B (north maintenance ring behind Bridge Operations), C (east ring behind Botany) or D (west ring behind Engineering). Check the `blob: spawned at …` console line and `bloblog.txt` to know which. Maintenance now opens only onto public hallways (four doors: both ends of the main corridor and the south ends of the two public side corridors), so growth has to break out into a public corridor before it reaches any department. Nothing is announced until a crew member sees it, and the reports only hint. Reaching a department is not a loss. The Blob plants a foothold behind the department's door and then spreads patches across the room. The more of the room it covers, the slower that department works, the more accidents and growth injuries it has (which go to Medical), and the faster station stability drains. At full coverage that is about 3 points a minute per department. Patches clear with Space Cleaner alone; the foothold needs Space Cleaner then melee, and severing it withers everything inside. Record which spawn you got, how long before anyone noticed, whether you found the way into maintenance, how many departments it took before you stopped it, whether a department getting worse was noticeable from its crew and from Medical's workload, and whether clearing it piece by piece felt worthwhile. Joints and the core still need the chemical opening followed by melee. Also test one save/reload midway through a partly damaged joint and one with a department overrun.

After **each** run and before starting another run of the same antagonist, close the game and run, for example:

```powershell
.\tools\collect-antagonist-playtest.ps1 -Antagonist Spy -SaveSlot 'Chemist 8' -Notes 'First-time solo; warning heard at Cargo'
```

The script prints a unique zip under `target/antag-playtests/`. Send that zip with a short recording or timestamps for the moments below. It copies no save or account/network log. `-IncludeUtilityAi` adds `ailog.txt` when crew decisions matter. Use `-OutputDirectory` if you want the zip somewhere else. Friends can run the same script in their own checkout and send their separate zip files.

For every run, ask the tester to answer these briefly in their own words:

1. What was the first clue, and what did you think it meant? At what approximate time did you act?
2. What did you try? Which attempt worked or failed, and did the feedback explain why?
3. Did you use chemistry, melee, a department request, or teamwork? Was there a meaningful choice between approaches?
4. Did the ending feel fair? If it surprised you, what information or time was missing?
5. Which part was tense or satisfying, and which part felt like waiting or cleanup?

Record the approximate in-game time of any bug, confusion, unexpected shuttle/ending screen, blocked route, lost item, reload, or co-op disagreement. Preserve a copy of the save if a reproduction is needed, but do not attach it by default. Tests and logs reveal rules and timing; the answers and recording reveal whether the encounter is understandable and fun.
