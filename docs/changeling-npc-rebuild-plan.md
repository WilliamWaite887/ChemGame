# Changeling rebuild: the hunt as NPC interactions

Status: **deferred, 2026-10-02.** William chose to patch the scripted slice
first. That patch is logged in `docs/antagonist-expansion-plan.md`, section 11,
"Second playtest". His answers to the questions below:

1. Patch first.
2. The victim is a real resident, and their department talks about them being
   missing.
3. It feeds once.
4. Security can finish it, on a roll of the dice.
5. "I couldn't really tell what was going on."

The original draft follows. It applies the Spy rebuild
(`docs/spy-npc-rebuild-plan.md`) to the changeling and builds on the
utility-AI fix wave (`docs/utility-ai-audit-2026-10-02.md`). The design
contract is still `docs/antagonist-expansion-plan.md` section 8. Two things that section says
about the utility AI are out of date:

- Pursuit can now hunt a named non-chemist.
- Witness memory, reports and Security canvasses exist.

## What the second playtest showed (`Chemist 3`, 2026-10-02)

All times are game seconds, from `changelinglog.txt` and `gamelog.txt`.

| t | What happened |
| --- | --- |
| 546 | The arc opened. Deckhand Rook was down in the west maintenance hall. `admit_to_medical` handed him to Medical in the same frame. Nobody radioed anything, and the board stayed empty, because its first line needs the scrap inspected. |
| 576–936 | The courier stood at Service. The scrap was never found (`evidence=false` all run), and you were doing orders. |
| 546–1113 | Rook never woke: 105 damage from start to end. Medical's Bicaridine request, very likely his, was delivered as an overdose at t=928. The sign had been down since t=788, so no retry reached the window. In playtest 1 the account never came either. |
| 936 | It left Service. Steward Amari saw it and said so. **Worked.** |
| 976 | The hatch started, and Receiving radioed it. **Worked.** |
| 1007 | You reached the dock 31 s later, and it changed in 1.5 s. |
| 1008–1046 | The fight, about 40 s. You took three strikes (24 brute), and three of your splashes became spills in Cargo Receiving. Between strikes it kept working the hatch: 25 s of its 120 s went by while you were standing there. It was never put down (`chilled=0s rupture=0`). |
| ~1050 | You left toward the lab. It finished the hatch at t=1113. **Loss.** |

Bugs this run surfaced:

- **It barked after the reveal.** The revealed monster said "No trouble. I know where it is." and "Since nobody's serving, I'll help myself to a look."
  - Every strike takes its `Errand` away. The module re-sends the walk afterwards, and `speech::notice_errands` barks on every new `Errand` that is not owned by `UtilityAction`.
- **It radioed spill complaints about your splashes**, three times, on the Lab channel. It is a `CrewMember`, so `chem_world::complain_about_mess` counts it as passing crew.
- **"Courier Vance" collides with Dr. Vance** on the radio.
- **The reveal narration is spoken by the courier.** "The courier's shoulder splits…" is a speech line from the courier itself. So is the regeneration line.
- **The log is blind to the fight.**
  - It writes an EVENT every second, because `clock` and `work_left` are in the change key.
  - It never records the creature's damage, sedation, chill or room.
  - `victim_in_medical` means "Medical has the case", not "in a bed".

## Diagnosis

What worked was what NPCs noticed: the departure sighting and Receiving's
hatch reports. What failed was scripted:

- an opening nobody perceives;
- a victim whose only way to talk is one Chemistry order succeeding;
- a hatch clock that ignores being fought;
- an actor outside the station's systems, which therefore barks and complains
  like scenery.

This is the Spy's diagnosis again: "the operative is a scripted controller."

## Principles (the Spy's, plus fairness)

1. **Progress means completed acts.** Acts take visible time in a place, and an interrupted act does not count.
2. **The changeling is a utility resident with a cover job.** It does real work tickets between plot acts.
3. **The station notices through perception.** Witnessed acts leave memories, casualties are found by the ordinary casualty path, and Security learns by asking.
4. **There are two real routes.**
   - In person: find it, confront it, fight it, finish it.
   - Through the window: what you supply decides how Medical and Security do.
5. **Fairness is unchanged.**
   - An unexposed changeling is an ordinary person: ordinary injury, Medical, prompts and replies.
   - No hidden-species signal shows before a public reveal.
   - The cover stays a visitor identity; copying a resident's face waits for the P7 identity audit.

## The hunt, as acts

Each step is a `ChangelingAct`. It is offered through
`UtilityOpportunityBuffer` and committed by the `covert.rs` contract:

- recheck at commit;
- publish `UtilityConsequenceResolved`;
- record it in the replay ledger;
- advance the plot on `Applied` only.

| # | Act | What you see | What it leaves | Interrupt |
| --- | --- | --- | --- | --- |
| 1 | **Cover work.** Real Cargo or Service tickets. | A courier helping out. | Nothing. | n/a |
| 2 | **Stalk.** Hang near one resident whose routine takes them somewhere quiet. | A courier hanging near the same person more than its job explains. | `SuspiciousHandling` memories about that resident in whoever sees it. | Stay with the resident, or warn them by talking to them. |
| 3 | **Feed.** Covert, and refused while anyone watches (`CovertSight::observed`). The arm half-unfolds, it grips for a few seconds, and the resident collapses. | Only if you are there, or an NPC is. | A real casualty on the floor, with real damage and recoverable. A tissue scrap. The victim's own memory of the attacker. An investigated attack incident. | Be there: any witness prevents the commit. |
| 4 | **Leave.** Hatch work at the dock in 15 s chunks, like the Spy's relay chunks. Progress is banked and saved; an interrupted chunk is lost. | It at the hatch. Receiving's three reports, as now. | The loss. | Fight it, sedate it, stand in its reach. |

## The station's response

- **Discovery.** The victim is a real resident, so `crew::handle_crew_collapse` does the work:
  - an unwitnessed collapse is an `UnannouncedCasualty`;
  - whoever finds them reports it, and Medical opens a real case.
  - The finder adds one hint line about the scrap, e.g. "There's skin on the floor by him that isn't his." It never says where to go or what to do.
- **The victim talks.** Once conscious, by any treatment (stock, the window, or your own syringe):
  - talking to them names the courier;
  - a Security interview of them does the same.
  - The account no longer depends on one order.
- **Investigation.** The feed opens an investigated incident about the attack.
  - Security canvasses witnesses.
  - An `Identified` case names the courier.
  - BruteInjury is not investigated today, so this needs either a new `IncidentKind::Assault` in `interviews::worth_investigating` or a module-opened case, as the Spy's `case::open_cases` does.
- **Confrontation.** A named courier confronted by anyone changes in front of them: a chemist with evidence, or an officer with a case.
  - The reveal is public: any witness, not only a chemist at the hatch.
  - It then fights whoever is in reach.
- **Your share through the window.**
  - Medical's request for the victim is the shortcut to the account.
  - Security asks for a sedative once there is a case. Officers carry the doses, which is the dice roll, as with the Spy.

## The fight and the finish

**Keep:**

- the warned reveal;
- the committed strike;
- the exposed tissue knot;
- chill, then rupture, then seal in the case;
- one regeneration;
- rupture is durable;
- the kit at the dock;
- a sedative drops it.

**Fix:**

- **Being fought pauses the hatch.** The section-8 rule is "interruption pauses that work". Today it keeps working between strikes.
- **The strike can hit NPCs.** `CommittedStrike` only targets chemists today, and Security's route needs it to fight officers.
- **The revealed form is silent.**
  - No barks, talk replies or spill complaints.
  - The transformation and the regeneration are narrated on the Lab annunciator (or as an emote), not spoken by the courier.
- **Getting it down.** Bare fists need about 34 punches (≈27 s) inside its strike cycle; a wrench needs about 13. Whether that is the problem depends on what you tried (question 5).

## What stays

- The tissue, case, scrap and board-lead projections.
- `ChangelingForm`.
- The save in `progress.ron`.
- The `changeling.departure` and `changeling.case` markers. `changeling.victim` and `changeling.cover` become fallbacks.
- The log, rewritten:
  - EVENT lines on state changes only;
  - clocks and damage on SNAP lines;
  - the creature's damage, sedation, chill and room;
  - the victim's case status.

## Risks

- **Spy traps apply.**
  - It must not count as a core department character, or saved standing halves.
  - Targets must be on the floor.
  - Scripted holds need the `ScriptedErrand` handoff, or the invariants fire.
- **A real-resident victim.**
  - Feed damage must leave them recoverable: a collapse, never a death.
  - Their story, relationships and orders continue.
  - Pick only residents not already bound to another arc.
- **Stalls.**
  - If no resident is ever alone, it needs a fallback: feed on the authored maintenance spot, or leave hungry after a cap.
  - A stalled plot says so in `changelinglog.txt`.
- **Investigations.** They share the four canvass slots with Spy, Cult and covert incidents.
- **Old saves.** An in-progress scripted operation restarts at act 1 with its kit kept.
- **Cost.** About the size of the Spy rebuild.

## Phases (each ends playable)

1. **Changeling as a covert resident.**
   - Cover work, the stalk, and the feed on a real resident through the real casualty path, with the scrap.
   - Escape as banked chunks that pause while it is fought.
   - Includes the quick fixes: the log, the name, a silent revealed form, no spill complaints.
   - *Accept:* in a radio-hidden run you can spot the courier hanging around someone, and the victim gets found and treated without the window.
2. **The station responds.**
   - The discovery hint, the victim naming it, the attack incident and canvass, and a public reveal for any confronter.
3. **It fights everyone.**
   - The strike against NPCs, Security pursuit and sedative doses, and the window route.
4. **Tuning from playtests.** Feed cadence, hatch length, the strike, getting it down.

## Questions for William

1. **Direction.** Rebuild it as a utility resident like the Spy, or patch the scripted slice and playtest that first?
2. **The victim.** A real resident it attacks in an act you can witness or prevent, or keep the authored opening victim?
3. **Feeding.** Once and then leave, or several feeds (more casualties, more evidence) before it leaves?
4. **Containment.** Is the tissue finish always the player's job, or can Security do it with what you supply (a cryo reagent through the window)?
5. **The fight at the dock.**
   - What did you try?
   - Did you see each strike coming?
   - What were the three splashes?
   - Why did you leave at about t=1050?
