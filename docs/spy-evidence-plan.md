# Spy evidence: prevention in the lab, confrontation as the climax

Status: **agreed in design 2026-10-08; phases 1-5 implemented, uncommitted;
all 2,478 game tests pass on the final optimized test build;
normal game executable rebuilt, live acceptance pending.** Follows
[spy-npc-rebuild-plan.md](spy-npc-rebuild-plan.md) (phases 1-4 landed).

## Why

Audit 2026-10-08. The arc works, but its flow rewards the wrong things:

- **The cheapest counters gave the flattest ending.** Each of these made him
  walk off, and his walking off scored as a full win:
  - cutting the clamp twice;
  - pulling the cartridge from the locker;
  - searching the empty crate.

  The arrest only happened if he was exposed, so a player could win without
  ever meeting him.
- **There is almost no chemistry.** The only lab work was the sedative order.
- **The case solves itself.** These all fire without the player:
  - crew sightings;
  - the Engineering panel check;
  - Cargo noticing the loaded crate;
  - Security's own search of the crate.
- **The mark mechanic is invisible.** Warning the Bridge mark is the cleverest
  counter, and nothing points at it.

## The shape William chose

- **Prevention is the core.** You work a Syndicate cell in the shadows, and
  some of that work is supposed to stay low-key.
- **Direct confrontation is the climax**, if the story gets that far.
- **If you fall behind on prevention, you get pulled out of the lab.**
- **His walking off is a partial win**, because he was never caught.

## The ladder

**1. In the shadows (from the lab).** Each quiet step he takes leaves a trace.
Security collects the trace and brings it to the lab as an **evidence order**.
You find out what is in it, isolate it on the HPLC, print the analyzer report,
and take it to Warden Bex.

**2. Quiet endings, if you keep up:**

- **Blocked and identified: a full win.** Evidence names him before he has the
  cartridge, and Security picks him up quietly.
- **Blocked, never identified: a partial win.** He runs out of options and
  walks off through Cargo.

**3. Pulled out of the lab.** The operative steals the cartridge and the case
goes loud. Whoever sees him carrying it reports him. Bex makes one urgent radio
call addressing the connected chemists by their existing names. Securing the
cartridge safely yourself does not trigger this call.

**4. Confrontation.** He is named and holding the cartridge. You or Security
corner him. He fights and throws smoke, and is either downed or surrenders.
He is then walked to the cells.

- Catching him: a full win.
- The crate ships: a loss.

## Decisions (William, 2026-10-08)

1. **He drugs the mark instead of talking to them.** The drug comes from his
   own outside sources, not from the player.
2. **Security never names the compound.** They only want to know what the
   victim was drugged by. Finding it is your job.
3. **The mark lists only what they knowingly took.** The drug was given
   without their consent, so it is never on their list.
4. **The clamp and crate traces are "what's on this?" samples.** What you find
   points at the stores the compound came from.
5. **Confidence is one running total per suspect.** Three clean reports name him
   for certain. Two very clean ones can be enough. Three sloppy ones may not be.
6. **No wrong arrests from dice.**
   - Weak evidence makes Security wait and ask for more.
   - A wrong arrest happens only when the evidence *pointed* wrong, that is,
     when you isolated the wrong compound.
7. **A wrong arrest costs you standing with Security.** The jailed person's
   department loses their output while they are held.
8. **When blocked, he lies low instead of leaving.**

## The evidence order

The disputed-batch loop in [security_case/mod.rs](../src/security_case/mod.rs)
already does most of this: Security hands over a sample, you analyze it, and
the printed `AnalysisReport` goes to Bex. Extend that loop. Do not build a
parallel one.

### The sample

- **It is real chemistry.** The vial is a `Container` holding a `Solution`.
- **The mark's blood is a copy of their actual `Bloodstream`, taken when it is
  drawn.** It holds:
  - the drink the drug was slipped into;
  - their usual medication, if their data gives them any;
  - the drug.

  The drug metabolises, so a late draw can find little or nothing. Decide
  whether that is a feature: see question 1.
- **The clamp and crate swabs are authored.** Each holds the compound he used,
  plus whatever ordinary background chemicals that site would carry, for
  example the janitor's cleaner on a Bridge panel.
- **Every decoy compound belongs to an innocent person.** This is what makes
  wrong arrests traceable to a choice the player made:
  - the bartender who served the drink;
  - the medic who issued the painkiller;
  - the janitor whose cleaner is on the panel.

### What you hand Bex

The analyzer report lists every chemical left in the sample, with its purity
(`AnalysisReport::measure`). Bex reads off two things:

- **Pointed at.** The compound that dominates the report. Who that compound
  points to is set in the authored data.
- **Confidence.**
  - High when the report is almost all one compound at high purity, meaning you
    isolated it on the HPLC.
  - Low when the report is the raw mixture, or the isolate is thin.
  - **The confidence is printed on Bex's reply,** so you know whether to redo
    the work.

### Turning reports into an arrest

- **Each distinct trace contributes its latest finding to whoever it points at.**
  A corrected analysis replaces the old contribution. Reprints, repeat submissions
  and co-op copies never add extra points. Arrest requires **180 points**.
- **When one suspect passes the threshold, Security moves on them.**
  - If that is the operative, it is the quiet full win, or the start of the
    confrontation if he is already carrying the cartridge.
  - If it is an innocent, it is a wrong arrest.
- **A wrong arrest:**
  - costs Security standing;
  - takes the innocent off their department's work while they are held;
  - gives the operative time.

  The innocent is released after **180 seconds**, or sooner when corrected
  evidence drops below 180, the operative is caught, or the arc ends. Each actual
  wrong arrest costs **3 Security standing**; normal standing gains can recover it.
  The same suspect is held at most once per operation, preventing repeated arrests
  on unchanged evidence. The resident remains in their existing roster.
- **Below the threshold, nobody is arrested.** Bex asks for more.

### Where the orders come from

| Trace | When Security collects it | Sample |
|---|---|---|
| Crate tag | the clamp's pairing tag points at the crate, or Cargo flags it | swab of the tag |
| Clamp | the clamp is reported, by a crew sighting or the panel check | swab of the contacts |
| Mark | the mark complains of feeling strangely giddy while actually Euphoric | blood draw |

## Operative changes

- **`Talk` becomes `Dose`.** He slips the drug into the mark's drink while
  they are together. It is covert, with the same witness veto. The mark goes
  Euphoric and talks. William approved preserving the existing animation
  priorities: other symptoms may take priority over Giddy, so the mark's
  complaint triggers the blood assignment.
  - **Warning the mark still closes them to him.** He then lifts a keycard, as
    he does now.
- **He lies low instead of withdrawing.** Cutting the clamp, or searching the
  empty crate, no longer ends his operation:
  - he does his cover job for a while, then tries again;
  - every retry still costs a tamper module;
  - he walks off when he has no modules left **and** is still unidentified;
  - approved exception: if the cartridge is already secured, an unidentified
    operative abandons the impossible theft after the same bounded pause,
    even if he has unused modules.
- **A new partial-win outcome.** Phase 1 adds `StoppedUncaught` for "stopped,
  not caught", replacing the previous `StoppedDirectly` result for walking
  off. `player_won` still counts it as a win, with distinct ending copy.
- **"Pulled out" is triggered by the operative stealing the cartridge.** Security
  calls the chemists by name once, without naming an unidentified operative.

## Phases (each ends playable)

1. **Outcomes and lying low.** The partial-win outcome, lying low, and the
   change to when he withdraws. Small, and it fixes the perverse incentive by
   itself.
2. **Evidence orders.** Extend `security_case` with spy samples, confidence
   and Bex's reply. Start with the clamp swab only, so the whole loop can be
   played once.
3. **Dosing the mark.** `Dose` replaces `Talk`, and the mark's blood becomes
   the second trace.
4. **Suspects and wrong arrests.** Decoys point at real residents, confidence
   accumulates, and holds and releases happen. Add the crate trace.
5. **Loud phase and audit fixes.**
   - The "pulled out" call.
   - He walks to the existing Cargo Receiving departure point instead of
     vanishing at the crate. William selected this over adding an external doorway.
   - The second clamp gets reported.
   - Your own sightings check which way you are facing.

## Risks

- **The dose-identification design** (agreed, not built) plans a Medical
  scanner that reveals compounds. A scanner pointed at the mark would skip the
  whole blood-sample puzzle. If both ship, the scanner should not read other
  people, or should cost something real.
- **Your own vitals panel lists your bloodstream by name.** That is not a
  problem for these samples, which are the mark's blood or swabs, but do not
  give the player a way to read NPC blood for free.
- **Jailing a real resident.** The utility-AI traps memory notes that adding or
  removing a core character distorts a department's saved standing. The hold
  must remove them from the department's work without changing its roster.
- **Arc length.** Lying low makes the arc longer. Other arcs wait on
  `PressureLeases`, so cap how long and how often he lies low.
- **Readability.** The puzzle only works if the decoys are plausible and the
  textbook documents each drug's symptoms well enough to match Giddy to
  Euphoric.

## Phase 1 implementation (2026-10-08)

- William selected **60 seconds** for each lying-low pause. The authored
  `lie_low_seconds` and saved `SpyOperation::lie_low_left` drive it. No Spy
  acts are offered during the pause; an interrupted plot commitment is
  released through the shared utility-AI cancellation path, and cover jobs
  continue. Medical care, incapacity and post-discharge recovery still pause
  his operation.
- Cutting a clamp triggers the pause before restocking. Searching an empty
  crate triggers the pause before tagging again and fitting a fresh clamp,
  costing another tamper module. Stock is never replenished. A carrier whose
  crate is searched retains the existing bounded stranded/surrender behavior.
- A secured cartridge gives an unidentified operative one pause before an
  uncaught exit. Named operatives remain arrest targets, including those
  identified during the exit walk; a late completed `Leave` cannot end their
  case. Exhausted named operatives use the existing bounded surrender path.
- `ArcOutcome::StoppedUncaught` is a partial victory and still counts as
  `player_won`. Capture retains its existing full-win outcomes. The new variant
  is appended to preserve existing enum encodings, and the co-op protocol
  revision is bumped. Ending copy explicitly distinguishes an unsolved case.
- Focused Spy coverage checks 60-second pauses, finite retries, interruption,
  cover work, saved pauses, old saves, late identification and objective
  uniqueness. The existing direct-capture, Security-capture and Cargo-loss
  tests remain passing. `spylog.txt` now includes `lie_low_left`.
- Validation: 76 Spy, 87 campaign/director, 12 ending, 60 network and 19 world
  save tests passed, plus the shared stale-reservation cleanup regression
  (255 focused tests total). Rust formatting and `git diff --check` passed.
- Live acceptance still needs a forced Spy save: observe cover work for the
  pause, interrupt both attempts, reload during a pause, and compare an
  uncaught exit with an arrest. Physical exit routing stays in phase 5.
- Existing canvass and crate-tag identification remains for this phase.
  Replacing quiet automatic identification with lab evidence is later work.

## Phase 2 implementation (2026-10-08)

- William approved the clamp swab as **4u Space Lube, 3u Space Cleaner and
  3u Water**. Lube and cleaner begin at 80% purity; water at 100%. The mixture
  and its stores records are authored in `station.security-evidence.ron`.
- A reported/read clamp creates one durable trace assignment per campaign.
  An available real Security resident walks to the source, collects the vial,
  carries it to the existing Chemistry counter and requests analysis without
  naming a compound. Collection uses shared errands and ownership handoffs;
  emergency responders, busy officers and incapacitated bodies are respected.
- The bottle uses existing `SampleId`, `CaseSample`, analyzer and HPLC paths.
  HPLC keeps its identity, retains 3.6u lube and raises its purity to 95%.
  Bex reads the printed report in the submitting player's inventory, in person
  at Security. A label or another sample's report cannot substitute for it.
- Confidence is `100 * dominant share * purity * min(dominant units / 1u, 1)`.
  The raw swab scores 32/100; a normal lube isolate scores 95/100. Cleaner points
  to Service cleaning supplies; lube to operative kit stores. Water, unknown
  compounds, empty results and tied dominant compounds identify nobody.
  Bex gives both words and a number. **No scoring or arrests are added yet.**
- The latest scan replaces this trace's finding. Reports carry an
  authority-issued revision, saved with the trace counter, so a restarted
  session clock cannot invalidate new analysis. Reprints retain the revision;
  old copies cannot undo a newer finding and co-op submissions cannot stack it.
- Trace assignments, revisions and findings live in `SecurityCaseState` and
  use its existing world save. A collected vial survives as its actual world
  item and is recovered after reload; losing it never generates fresh chemistry.
  The new fields have defaults for old saves. Co-op protocol revision is 45.
- Clamp review shares Bex's existing case conversation, authorization and
  controller buttons. Players can switch between it and a disputed-batch case;
  the latter keeps its custody, reference-sample rules and affected order hold.
- Validation: 33 Security case, 89 machine, 6 analysis report, 19 world save,
  76 Spy, 87 campaign/director, 60 network and 12 ending tests passed
  (382 focused tests). Rust formatting and `git diff --check` passed.
  Live acceptance remains: observe the
  courier on the authored map, pick up the delivered vial, isolate and print it,
  submit it to Bex, reload during delivery and repeat with a real co-op guest.
  Blood sampling, cumulative suspects, wrong arrests and phase-5 audits await
  their separate design reviews.

## Questions for William

1. Answered for phase 3: normal metabolism remains; a late draw can miss the drug.
2. Answered for phase 3: optional usual medication is authored per Bridge resident.
3. Answered for phase 2: Bex gives both words and a confidence number.
4. Answered for phase 4: 180 seconds, with early release for corrected evidence,
   capture of the operative or the end of the arc.

## Phase 3 implementation (2026-10-08)

- William approved normal drug decay, optional medication data per Bridge
  resident, and one locker disclosure when the real Euphoric effect begins.
  The operative stays nearby while the swallowed dose absorbs. Warning the
  mark closes their access even after disclosure and forces the keycard fallback.
- `Dose` replaces `Talk`, with the existing covert witness veto and bounded
  patience, physical proximity and line-of-sight checks, and the shared
  consequence ledger. One dose is available per operation. Saves retain the
  dose flag, declared intake and symptom report; retries and reloads never
  replenish it. Treatment before disclosure can deny access without re-dosing.
- Authored intake is 18u Space Drugs at 80% purity in an 8u Ethanol drink;
  four Bridge residents also knowingly take 4u of their authored Bicaridine
  or Kelotane, and two have no usual medication. Everything enters through
  `Bloodstream::receive` with the existing ingestion absorption and metabolism.
  The mark declares the drink and any actual usual medicine, never the hidden drug.
- **William approved keeping the existing animations.** Hallucinations and
  drunkenness take priority over Giddy, so the mark's spoken/radio complaint of
  feeling strangely giddy triggers the blood assignment. The actual Euphoric
  status still governs disclosure; animation priorities and reagent effects
  remain unchanged.
- An available real Security resident follows the moving mark, draws on arrival,
  carries the bottle and delivers it through the same evidence loop as the clamp.
  The bottle copies the actual blood chemical compartment, excluding the stomach,
  without removing chemistry from the victim. Blood beyond the 30u bottle capacity
  becomes a proportional aliquot. Nothing is reconstructed or added at collection.
  Late collection, metabolism or treatment can leave little or no hidden drug.
- Blood and clamp have distinct saved case/sample IDs. Bex and the board support
  both traces, with explicit review buttons. Matching printed reports, ownership,
  revisions, co-op deduplication and confidence rules are shared. Ethanol points
  to Service drinks supplies, medicine to Medical supplies, and Space Drugs to
  operative kit stores. Cumulative suspect scores and arrests remain phase 4.
- Old trace saves default to Clamp; new operation fields have defaults. Existing
  resident body saves preserve blood and stomach chemistry. Co-op protocol is 46.
  The player vitals readout remains restricted to the local player.
- Validation: 81 Spy, 40 Security case, 89 machine, 6 analysis report,
  19 world save, 87 campaign/director, 60 network, 12 ending and 22 character
  animation tests passed on the final optimized test build (416 total).
  Rust formatting and `git diff --check` passed. New regressions cover actual
  absorption, existing visible symptom selection, witness and wall vetoes,
  one-time dosing, warning after disclosure, treatment denying disclosure,
  moving-patient collection, a naturally empty late draw, snapshot persistence,
  separate trace review and rejection of another sample's report.
- Live acceptance remains: watch the dosing and complaint on the authored map,
  warn the mark before/after disclosure, delay or treat before the draw, complete
  HPLC/analyzer/Bex submission, reload in flight and repeat with a real co-op guest.

## Phase 4 implementation (2026-10-08)

- William approved **180 cumulative points**, **180-second wrong holds**, and
  **3 Security standing lost once per actual wrong arrest**. Each distinct trace
  contributes only its latest result to one suspect. Reanalysis can move or remove
  the contribution; repeated reports and co-op copies cannot accumulate points.
  Two 95-point isolates authorize an arrest; three raw 32-point traces do not.
- Stores mappings are explicit in `station.security-evidence.ron`: Space Lube and
  Space Drugs point to this operation's cover identity; Space Cleaner to Janitor
  Malik; Ethanol to Steward Amari; Bicaridine to Dr. Vance; Kelotane to Nurse
  Okonkwo; Oil to Tech Lindqvist. Campaign identity stays in the saved docket,
  preventing later operations from inheriting earlier evidence.
- The crate swab contains **4u Space Lube at 80%, 3u Space Cleaner at 80%, and
  3u Oil at 100%**. A discovered pairing tag, Cargo report or searched crate opens
  one assignment. A real officer visits the crate, collects and delivers the
  physical vial. It uses the existing HPLC/analyzer/report, reanalysis and save
  paths. Bex and the case board expose the third trace and current suspect totals.
- Quiet tag and canvass attribution no longer automatically name the operative.
  Direct sightings of illicit work and a carried cartridge still expose him;
  physical search and objective recovery still work. Lab identification before
  theft pauses covert acts while existing Security officers fetch him quietly.
  Identification after theft uses existing pursuit, smoke, surrender and custody.
  A correction can retract lab authorization without erasing a direct sighting.
- An innocent arrest requires a real officer's completed visit. Only then does
  the timer start and standing change. Shared utility interruption releases work
  reservations and custody escorts use the existing booking desk and cells.
  Held residents retain their entity, body, department membership and standing
  roster. Full cells, missing spots or failed routes never despawn them.
- Holds release at expiry, on a corrected total below threshold, on actual
  capture of the operative, or on the end of the arc. Surrender alone is not
  capture. A saved arrest record prevents repeated holds on unchanged evidence
  in that operation. Medical and incapacitation controllers keep priority;
  normal utility ownership resumes after their existing handoff.
- The world save retains the campaign cover, arrest record, remaining time and
  release reason. Transient custody control is rebuilt after physical restoration,
  before utility work resumes. Reload never restarts the hold or reapplies the
  penalty. New save fields default for old saves. Co-op protocol is **47**.
- Validation: all **2,471 game tests passed** on the final optimized test build,
  including **52 Security case tests**, **85 Spy tests** and **19 world-save tests**.
  New coverage checks replaceable contributions and copy deduplication, explicit
  mappings, physical arrest before any penalty, one-time holds, expiry and
  corrected release, surrender versus capture, campaign-end release, medical
  ownership, saved remaining time, safe custody fallbacks, actual crate delivery,
  quiet versus loud capture and the production plugins' update ordering.
  Rust formatting and `git diff --check` passed.
- Live acceptance remains: complete two
  independent isolates and observe a quiet pickup; submit cleaner isolates and
  watch Malik reach booking/cells, lose work and resume on release; correct a
  pending and an active hold; reload mid-hold; repeat report submission with a
  real co-op guest. Phase 5's choices were approved separately below.

## Phase 5 implementation (2026-10-08)

- William selected **one theft call**, **the existing Cargo Receiving departure
  point without a new external doorway**, and a **120-degree horizontal sighting
  cone**. Replacement clamps restart the ordinary reporting checks while keeping
  one clamp evidence assignment per operation.
- A successful physical `Open` act prompts an urgent Security transmission from
  Bex, addressing all present chemists by their existing account-derived names.
  It reports the stolen cartridge and asks for help recovering it before Cargo
  ships it. It does not expose or name the operative. Failed thefts and safe
  player recovery never trigger it; the saved `pulled_out` flag prevents repeats
  and defaults for older saves. Radio uses the existing shared co-op log.
- `Leave` now targets the existing `changeling.departure` map marker in Cargo
  Receiving through an authored `Departure` site. Ordinary utility navigation
  performs the walk and the one-second departure action. The completion still
  requires physical arrival and an unidentified, free, able operative. Missing
  targets, failed routes and late identification cannot resolve an escape.
  The director excludes this shared transit destination from the Spy's exclusive
  encounter claims, preserving concurrent Spy and Changeling campaigns.
- Starting a fresh tamper module clears `tamper_reported` and the panel-check
  countdown, allowing a second real crew sighting or routine Engineering visit
  to report it. Returning to a half-fitted module does not reset its report.
  Existing trace identity and sample custody prevent duplicate clamp evidence.
- Player sightings require the operative within 60 degrees either side of the
  player's authoritative facing direction. Existing range, wall, deck and
  consciousness checks remain. Horizontal view yaw already travels in co-op;
  camera pitch does not affect this approved cone.
- Automated validation: all **2,478 game tests passed** on the final optimized
  test build, including **91 Spy tests**, **52 Security case tests**, the authored
  Cargo Receiving route check, and concurrent-antagonist admission. Regression
  coverage checks named co-op call contents without automatic exposure, failed
  thefts, saved one-time calls, safe player recovery, view-cone boundaries,
  existing sight restrictions, failed/missing exit targets, late identification,
  replacement-clamp reporting and evidence deduplication. Rust formatting and
  `git diff --check` passed. `cargo build --bin chemgame --offline` succeeded;
  `target/debug/chemgame.exe` contains all five phases. Live gameplay was not run.
- Live acceptance remains: hear the named
  theft call solo and with a guest; observe a replacement clamp being reported;
  turn away from and back toward illicit work; and follow a withdrawing operative
  from the freight bay into Cargo Receiving, including late identification.
