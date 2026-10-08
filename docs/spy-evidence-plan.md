# Spy evidence: prevention in the lab, confrontation as the climax

Status: **agreed in design 2026-10-08; nothing built.** Follows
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

**3. Pulled out of the lab.** The cartridge leaves the locker and the case goes
loud. Whoever sees him carrying it reports him, and Security calls you in
person.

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

- **Each report adds its confidence to whoever it points at.**
- **When one suspect passes the threshold, Security moves on them.**
  - If that is the operative, it is the quiet full win, or the start of the
    confrontation if he is already carrying the cartridge.
  - If it is an innocent, it is a wrong arrest.
- **A wrong arrest:**
  - costs Security standing;
  - takes the innocent off their department's work while they are held;
  - gives the operative time.

  The innocent is released when the real operative is caught, or after a set
  time. No penalty is permanent.
- **Below the threshold, nobody is arrested.** Bex asks for more.

### Where the orders come from

| Trace | When Security collects it | Sample |
|---|---|---|
| Crate tag | the clamp's pairing tag points at the crate, or Cargo flags it | swab of the tag |
| Clamp | the clamp is reported, by a crew sighting or the panel check | swab of the contacts |
| Mark | the mark is seen acting giddy (Euphoric, already animated), or complains | blood draw |

## Operative changes

- **`Talk` becomes `Dose`.** He slips the drug into the mark's drink while
  they are together. It is covert, with the same witness veto. The mark goes
  Euphoric (the Giddy animation) and talks.
  - **Warning the mark still closes them to him.** He then lifts a keycard, as
    he does now.
- **He lies low instead of withdrawing.** Cutting the clamp, or searching the
  empty crate, no longer ends his operation:
  - he does his cover job for a while, then tries again;
  - every retry still costs a tamper module;
  - he walks off only when he has no modules left **and** is still
    unidentified.
- **A new partial-win outcome.** `ArcOutcome` has three variants today, and his
  walking off scores as `StoppedDirectly`. Add one for "stopped, not caught".
  `player_won` still counts it as a win. `ending/mod.rs` needs a title and text
  for it.
- **"Pulled out" is triggered by the cartridge leaving the locker.** Security
  calls the chemist by name.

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
   - He leaves through a real exit instead of vanishing at the crate.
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

## Questions for William

1. Should the drug wearing off before the draw be a feature (a timer you can
   lose to) or something to remove (the sample always has a trace)?
2. Should the mark's "usual medication" be data for each resident, or a few
   shared defaults?
3. Is a printed confidence number acceptable, or should Bex say it in words
   ("solid", "I'd want more")?
4. How long is a wrongly arrested person held: a fixed time, or until the
   operative is caught?
