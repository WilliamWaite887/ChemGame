# Spy rebuild: the plot as NPC interactions

Status: **approved 2026-10-02; phases 1-4 landed (uncommitted, unplaytested); phase 5 (tuning) not started.**

Phase 1 as built: the operative is a utility resident (`cover_profile`, `UtilityControlBundle`); each plot step is a `SpyAct` (`src/spy/acts.rs`) with the covert witness veto; extraction banks 15 s relay stretches; `drive_operation` is strategy only; Medical goes through `crew::handle_crew_collapse`. Site reservations are scoped per operation, because a despawned operative never releases his claim.

Phase 2 as built: Officer Dunn is gone. `case::open_cases` opens a Security-domain Tampering incident on the reported clamp and a Theft incident on the emptied locker once tampering is known; the existing canvass interviews witnesses, and an incident attributed to the operative exposes him (`lines.canvass_named`). `support::respond` uses real Security residents: a heard relay sends one to look, a named operative within 12 m is hunted by up to two with `combat::Pursuit` (now able to target a named non-chemist), one farther off is fetched by a walk, and an officer at arm's length cuffs him once he is down or surrenders (`StoppedByDepartments`). Delivered sedative becomes doses the hunters try in reach. Without it they brawl to his `surrender_damage`. Open: he never flees or fights back, so a named operative is nearly always caught; the dice now live mostly in whether the canvass names him.

Phase 3 as built: with the clamp armed, the locker needs access (`SpyOperation::has_access`). He gets it from the mark, a Bridge resident picked per campaign and saved by name, over `mark.conversations` `Talk` acts (face to face within 3 m, spoken aloud as speech bubbles, `cooldown_seconds` apart). Each conversation leaves a `SuspiciousHandling` memory about the locker in whoever is close, which is what the Theft canvass asks. Talking to the mark after he has started makes them say who has been asking (on the log, as the mark) and closes them to him. Closed or gone, he `Lift`s a keycard off the nearest other Bridge resident: covert, refused in front of anyone but the victim (`CovertSight::observed_except`). With no Bridge crew at all, access is free. Deviation: the plan said lift from the mark's work post; this lifts from a person, because Bridge posts have no stable per-resident marker.

Phase 4 as built: the relay is gone. At the same Cargo marker (`spy.transmitter`, kept for the map) he `Tag`s an outgoing crate, then `Stash`es the cartridge in it (`CartridgeCustody::Crate`, `CrateState::Loaded`). The loss is `freight_dispatches` (3) real Cargo `DispatchFreight` completions later (`utility_ai::CARGO_DISPATCH_JOB`), whatever happens to him; he loiters by the crates meanwhile. A Cargo worker who sees the loaded crate flags it (`lines.crate_notice`, a place not a person); Security walks over and searches it. Searching the crate (chemist or officer) recovers the cartridge and its routing tag names him. Securing him after the stash recovers it too (he gives up the crate). Serde aliases keep old saves loading (`Transmitter`, `PlantTransmitter`, `Extracting`, `Planted`, `Transmitting`, `Seized`, `transmitter`, `extraction_warned`, `relay_read`). The relay beacon and `audio::RelayHum` are removed; the crate is the station kit's `decor_cargo_parcel.glb`. Not done: freight custody on the conveyor itself (the parcels in `src/freight` are unreplicated scenery), and Cargo cannot be told to hold a shipment.

William's answers to the open questions:
- Freight replaces the relay entirely.
- A real Bridge resident may be the mark.
- Security can catch him without the sedative: slower and riskier, with the
  sedative as the better route.

## Why

Playtest `Chemist 5`, 2026-10-02 (`spylog.txt` + `gamelog.txt`):

- **Following the officer showed nothing.** After the sedative was delivered, William
  followed Officer Dunn. Dunn strolled down the hallway while the plot advanced
  out of sight.
- **Looking in person found nothing.** Going out to look for the spy turned up
  nothing strange.
- **The arc was decided by a hidden dice roll.** Dunn missed twice and the
  extraction finished.

The fixes made that day treat the symptoms: Dunn hurries, the live relay hums and
pulses, and crew who see the carrier say so. The underlying shape stays:

- **The operative is a scripted controller.** `drive_operation` walks him
  between four sites and runs a private countdown at each (8 s, 14 s, 10 s,
  150 s). Nobody else takes part in any step.
- **Security is a scripted sidekick.** `support::run_officer` is one synthetic
  officer with no link to the Security department.

That is exactly what [covert.rs](../src/utility_ai/covert.rs) says an
antagonist must not be:

> "a covert action is ordinary embodied behaviour that happens to be selfish.
> An antagonist is not a special controller, does not get a private movement
> path, and does not bypass reservations, buckets, or perception."

The Cult already follows that rule ([cult_acts.rs](../src/utility_ai/cult_acts.rs)),
and it is why the Cult reads as people doing things.

**Goal:** every step of the theft is something one NPC visibly does, usually to or
with another. Every step can be seen, interrupted and investigated. The station's
response is made of the same kind of acts, by the real Security department.

## Principles

1. **Progress means completed acts, not elapsed seconds.** Acts still take time,
   but the time is spent visibly, in a place, often with another person. An
   interrupted act does not count.
2. **The operative is a utility agent with a cover job.** Between plot acts he
   does real Engineering or Cargo work tickets, so he looks like crew because he
   *is* working. Plot acts score alongside that work, like the Cult's acts.
3. **The station notices through perception, not through scripts.**
   - A witnessed act leaves a memory: `perception::StimulusKind::SuspiciousHandling`
     for ambiguous acts, a direct report for plain ones.
   - Security learns by asking around.
   - Nobody knows anything they didn't see or hear.
4. **The player sees the same world.** The player can watch him, tail him, step
   between him and his target, or take what he planted. The radio reports
   discoveries, and the scene shows what is happening.
5. **There are two routes, and both are real.**
   - *In person:* find him and stop him yourself.
   - *Through the window:* what you supply decides how well Security does. The
     dice roll stays here, by request.

## Building on the utility-AI fix wave (2026-10-02)

The utility-AI audit fixes (`docs/utility-ai-audit-2026-10-02.md`) landed after
this plan was first drafted. They change how several pieces must be built.

- **A witness can only answer about the incident's own subject.**
  `interviews::record_testimony` answers from
  `memory.best_about(subject, SuspiciousHandling, ..)`, where `subject` is the
  incident record's subject.
  - So each plot act must emit `Stimulus::new(SuspiciousHandling, at).about(X).by(operative)`,
    where `X` is exactly the entity the matching incident names:
    - the clamp device for the Tampering case;
    - the locker for the Theft case;
    - the freight unit for the shipment.
  - A witness who saw him somewhere else, doing something else, cannot convict
    him. That is the intended protection against naming an innocent person.
- **Covert acts report their real effect.** Plot acts must follow the
  `covert.rs` reference adapters:
  - recheck the target, reach, sight, witnesses and supply at commit;
  - publish `UtilityConsequenceResolved` (`Applied`, `Partial` or
    `Prevented(..)`) correlated to the claim;
  - record it in `UtilityConsequenceLedger`, so a replayed completion cannot
    advance the plot twice.
  - Plot progress reads `Applied` only, never `UtilityActionResolved::Completed`.
- **`Prevented(Observed)` is a design tool, not a failure.** The reference acts
  refuse to commit while a witness is watching, and the clamp and the locker
  should do the same. Hovering by the panel and walking off when you look
  becomes something you can see happen.
  - Not every act should refuse. Carrying the case through public halls should
    still be seeable; that is the point of the witnessed-carrier report.
- **Concealment matters.** Actor-attributed handling uses the actor's chemical
  concealment, so a drug that hides the operative also shrinks witness sight
  range. That is a possible chemistry lever on both sides, including the player
  dosing him to make him *easier* to see. It is out of scope for phase 1 but
  should not be designed against.
- **Investigations are bounded.**
  - At most four canvasses run at once.
  - Closed cases go into bounded history.
  - An incident is never reopened.
  - The Spy's cases share those four slots with the Cult and covert incidents.
    The Spy should therefore open one case per thing found (clamp, locker,
    crate), never one per sighting.
- **Findings already have a consumer seam.** `record_findings` attributes a
  closed `Identified(suspect)` case onto the incident (`IncidentLedger::attribute`).
  The Spy should treat its own incident gaining a `source` equal to the operative
  as "Security has named him". That would be a fourth way he gets named, beside
  the relay tag, a chemist's own sight and a crew report of him carrying.
- **Decisions are re-made on a cadence.** Active actors now reconsider on a
  staggered interval, and Emergency offers can cut in.
  - A plot act needs a commitment and interruption policy that ordinary cover
    work cannot steal, while a casualty or an attack on him still can.
  - Security's pursuit of a named operative should be offered as Emergency.

## The operation, as acts

Each row is one act, offered through `UtilityOpportunityBuffer` like the Cult's
acts and resolved through `UtilityActionResolved`.

| # | Act | What you see | What it leaves | Interrupt |
|---|---|---|---|---|
| 1 | **Work the mark.** Several short conversations with a Bridge resident (e.g. Yeoman Sissel) to learn the locker routine. Uses the Cult's Recruit pattern: face to face, the listener must stay in range, cooldown per pair. | The cover worker chatting with Bridge crew more than their job explains. | A `SuspiciousHandling` memory in nearby witnesses. The mark remembers who asked. | Walk up and the talk ends. Treat or warn the mark (talk to them) and the mark stops being useful. |
| 2 | **Fit the clamp.** As now: physical, at `spy.tamper`. | Him at the panel. | The clamp, and crew reports as now. | Cut it (as now). The module stock stays finite. |
| 3 | **Open the locker.** Needs act 1 to have succeeded, or a fallback: lift a keycard from the mark's work post (an item custody act). | Him at the locker. | An empty locker, plus a `Theft` incident when someone checks it. | Pull the cartridge first (as now). |
| 4 | **Stash it for shipment.** Carry the cassette to Cargo and hide it in an outgoing freight unit. | Carrying the case through public halls; crew who see it report it (built 2026-10-02). | A tagged freight unit. | Search the outgoing freight. Cargo staff who see him at the crates report it. |
| 5 | **The shipment leaves.** Not his act: Cargo's own `DispatchFreight` job (`cargo_pilot.rs`) sends the freight out when Cargo residents get to it. | Cargo staff loading and dispatching. | A loss: the cassette is gone. | Get to the tagged unit before dispatch, or delay Cargo (they are busy, hurt, or told to hold). |

What this replaces:
- **The relay countdown.** The 150 s extraction becomes act 5, whose timing comes
  from real Cargo work. A quiet Cargo department is slower to dispatch, and a
  busy one is faster.
- **The relay itself.** It is either retired or becomes the contact ping (see the
  questions).

## The station's response, as acts

- **Discovery.** A reported clamp opens a real `IncidentKind::Tampering` case in
  `IncidentLedger`, whose subject is the clamp device entity (see the fix-wave
  section). Its location must be the floor beneath the clamp, not the clamp
  itself at 1.1 m, in case any responder walks to it. Security's investigator role (`interviews.rs`) already claims
  interview tickets for Tampering incidents. Officers walk to each plausible
  witness and ask. Testimony carries its modality ("I saw" against "I heard").
- **Building the case.** Interviews accumulate on a case:
  - The mark says who kept asking about the locker.
  - A Cargo worker saw someone at the crates.
  - Enough eyewitness testimony names him. This joins the existing ways he gets
    named: the relay tag (or its replacement) and seeing him yourself.
- **Arrest.** A named operative is pursued by real Security residents, using
  `combat::Pursuit` as `combat/security.rs` already does for assaults:
  - Officers run, at 3.8 m/s.
  - More than one can converge.
  - They give up if he outruns the leash.
- **Your sedative.** If you supplied it, officers carry doses and try them as Dunn
  does today, which is where the dice roll lives. Without it they brawl, and he
  can win or slip away. The synthetic Officer Dunn retires.
- **Your share.** The window still matters at every stage:
  - Security asks for the sedative once there is a case.
  - Medical may ask for something if the mark gets hurt.
  - Analysis of clamp residue can stand in for a missing witness, through the
    existing evidence and analysis route (`security_case`).

## What stays

- **Fixtures.** The locker, clamp and cartridge stay, with their GLBs.
- **Evidence and board.** The case board lines, the hint rules and the `SpyLead`
  projection stay.
- **Capture rules.** Exposure, intervention grounds, surrender, secure, Medical
  admission and the warned recovery stay.
- **Persistence.** `SpyState` saves and the world-owned cartridge stay. A
  freight-stashed cartridge needs custody added to the freight unit.
- **Today's fixes.** The varied cover, panel check, hurried responders and
  witnessed-carrier reports stay. The panel check becomes a normal Engineering
  maintenance ticket.

## Risks (known traps)

- **Turning the operative into a resident.** Watch the known utility-AI adapter traps:
  - He must not count as a core department character, or saved department
    standing halves.
  - Targets must be on the floor, or the department stalls silently.
  - Scripted residents need `ScriptedErrand` handoffs that satisfy
    `utility_ai::invariants`.
- **Stalls.** Every act needs a fallback when its partner is busy, down,
  converted (Cult overlap) or dead:
  - another Bridge resident for act 1;
  - the keycard lift for act 3;
  - a retry delay.
  - A plot that cannot advance should say so in `spylog.txt`, not just sit.
- **Cargo dispatch pace sets the difficulty.** Measure real dispatch intervals in
  `ailog.txt` before tuning.
- **Old saves.** An in-progress old operation restarts at act 1 with stock and
  case kept. That is the same policy `adopt_replacements` used.
- **Entity identity across a reload.** Memories, testimony and incident
  subjects hold `Entity` values. The clamp, locker and operative are rebuilt on
  load with new entities, so testimony gathered before a save would point at
  entities that no longer exist.
  - As of 2026-10-02 neither survives. `progress.ron` does not save `NpcMemory`,
    and `reset_investigations` clears the `InvestigationLedger` on entering play.
  - So the Spy's own saved case flags (`CaseFile`, plus the exposed list on the
    arc) are the durable record. A reload loses Security's half-built canvass,
    and they start again.
  - Decide in phase 2 whether that is acceptable, or whether an in-progress
    case's testimony should be saved by stable name.
- **Cost.** This is comparable to the Cult rebuild, not a patch.

## Phases (each ends playable)

1. **Operative as a covert resident.**
   - The plot acts are covert adapters following the `covert.rs` contract:
     commit-time recheck, `UtilityConsequenceResolved`, the replay ledger, and
     `Prevented(Observed)` for the clamp and locker.
   - Cover job and the existing four steps re-expressed as acts (clamp, locker,
     carry). The extraction stays the relay for now.
   - Proves the utility integration and that he looks like crew.
   - *Accept:* a radio-hidden run where William can find him from what he is
     doing.
2. **Security investigates.**
   - The Tampering incident, interviews, a case that names him, and pursuit by
     real officers.
   - The sedative becomes officer doses, and Dunn retires.
   - *Accept:* following an officer shows the case being built.
3. **Work the mark.** Act 1, plus the keycard fallback.
4. **Freight extraction.**
   - Acts 4 and 5, freight custody, and an intercept at the crates.
   - The relay retires or becomes the contact ping.
5. **Tuning pass from playtests.** Dispatch pace, interview count and pursuit leash.

## Phase 1 technical design (2026-10-02)

- **One new action id.** `UtilityActionId::SpyAct`, with the plot step encoded
  in the opportunity's `target_key`: plant, fit, restock, open, a relay chunk,
  leave. The only exhaustive matches to extend are `speech` (no line) and
  `utility_ai` activity (`Working`).
- **The body.** `spy::spawn_operative` adds `StationResident`, a
  `UtilityControlBundle` and an `NpcJobProfile` built from the cover role,
  exactly as `scripted_residents` does for Tech Boyle and Grower Aleksy, but
  without joining that const registry.
  - Engineering covers get `engineering.inspect` and `engineering.maintain`.
  - Cargo covers get `cargo.operations`.
  - Between plot acts he does real tickets, and he is never in a department
    roster's core.
- **Offering acts.** `spy::offer_spy_acts` joins
  `utility_ai::OpportunityProviders`. While he is free, able, out of Medical and
  not recovering, it offers the act the plot needs next:
  - bucket `Important`, so plot outranks his cover work while casualties and
    attacks still win;
  - target: the floor at the site;
  - an exclusive reservation per site;
  - timing from `station.spy.ron` scaled for co-op.
  - It applies the witness veto (`CovertSight::observed`) to fit and open, and
    offers relay chunks only while the pressure lease has room.
- **Applying acts.** `spy::apply_spy_acts` reads `UtilityActionResolved`
  (`SpyAct`) and follows the `covert.rs` contract:
  - recheck phase, target, reach, ability and observation;
  - publish `UtilityConsequenceResolved`, deduplicated through
    `UtilityConsequenceLedger`;
  - emit `SuspiciousHandling` stimuli about the clamp or locker by him;
  - then apply the same transitions `drive_operation` used to apply at the end
    of a timed step.
  - The extraction becomes relay chunks (15 s each) whose total progress is
    saved, so an interruption loses at most one chunk.
- **What `drive_operation` keeps.** The strategy only: the cover clock, replan,
  dropping the cartridge when down, surrender, the stranded timer, smoke,
  chemist exposure, and projecting "being fitted" and "transmitting" from what
  he is visibly doing.
  - Transmitting means the relay phase with him at the relay, able and free.
  - It no longer walks him or counts work.
- **Holding still.** A surrendered or stranded operative is taken off utility
  work with the `ScriptedErrand` + standing `CrewRoute` handoff
  (`interrupt_utility_action`). That keeps the ownership invariants.
- **Medical.** He is now an ordinary utility resident, so
  `crew::handle_crew_collapse` and Medical treat him like anyone else.
  - `admit_to_medical` and the `ReturnedOnDischarge` lending path are removed
    from the Spy.
  - Leaving Medical's control (`MedicalTransport` back to `UtilityAction`)
    triggers the warned recovery pause.
- **Tests.** `src/spy/tests.rs` moves from teleport-and-wait to the `covert.rs`
  pattern: offers are asserted, and completions are injected as
  `UtilityActionResolved`.

## Questions for William

1. **Extraction.** Should freight replace the relay entirely, or should the relay
   stay as a second, louder escape route he falls back on when you search the
   crates?
2. **The mark.** Is it fine for a real resident (Yeoman Sissel or another Bridge
   crew member) to be the person he works on? Their own story and personality are
   untouched, but they are involved.
3. **Security without the sedative.** Should officers be able to catch him alone
   (slower and riskier), or only with your sedative? Today they don't act at all
   without it.
