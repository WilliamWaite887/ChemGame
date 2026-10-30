# Antagonist expansion: implementation and asset handoff

Status: **implementation in progress — P0/P0A done; Spy/Blob prototypes and first assets built; Rogue AI equipment assets integrated and rendered (section 19). Live and guest acceptance remain open.**
Revision: **2026-09-26 melee integration; required chemistry-plus-melee tough finales.** This revision incorporates the user's approved combat direction and inspection of active melee work. It supersedes the earlier optional-chemistry core shutdown and chemistry-only/containment-only tough-finale routes.
Prepared 2026-09-26 against checkout `1840f12` plus the working tree inspected that day.
Re-read current source before implementation: Cult, combat, crew, showdown and Cult assets were already being edited. Symbol references below are navigation aids, not permission to overwrite concurrent work.
Other work was committed during planning; the later observed HEAD was `d7545e4` (`cult assets`). This document does not own or modify that work.
The melee follow-up inspected modified and untracked working-tree files at that HEAD; the Git index was empty. The code changed during inspection, including chemical combat tempo. Treat the capability ledger below as a dated snapshot, recheck the relevant contracts before each packet, and coordinate with the active combat/animation owner rather than duplicating their work.

## 1. Direction and scope

Build four potential opponents for the chemist: a Syndicate spy, a changeling, a rogue station AI, and a spreading blob. Judge each by the decisions it gives the player, its readable counterplay, and the cost of making it work in this game. Do not ship four variations of the same chemical delivery checklist.

The user's decisions governing this plan:

- **Keep the current Cult.** Its recent gameplay, progression, combat work, assets and aftermath are the baseline to protect. Improvements may be proposed separately; they are not prerequisites for these antagonists.
- **The old non-Cult implementations are disposable.** Their dialogue, orders, finale forms and balance are not design requirements. Reuse functioning infrastructure, not obsolete gameplay just because it is already authored.
- The Cult supplies the structural pattern: station clues, escalating physical trouble, preparation through ordinary chemistry, direct intervention, a confrontation, and persistent consequences. It does not require every antagonist to have wards, three waves, an altar, or a sealing interaction.
- This is a detailed handoff for another implementation agent, including asset concepts. It does not authorize silently treating untested concepts as successful.
- **Required hybrid combat in tough phases:** the Blob core, AI command coupling and revealed Changeling containment phase require a chemical intervention followed by validated melee/physical follow-through. Chemistry must change a visible material or biological condition. Normal Spy skirmishes, ordinary surface growth and early operation prevention retain flexible solutions. In co-op the team can divide these jobs; each player need not perform both.

The implemented solo/co-op **chemist campaign** currently runs one active major antagonist at a time. Consume the user's shared melee system and extend only the encounter contracts identified below. Section 18 adds the user's longer-term target of simultaneous major arcs governed by station stability; it is a staged migration after the single-arc encounters, not a claim that concurrency already works. Playable antagonist roles, PvP expansion, a second player weapon/combat system, new station departments, general destructible station architecture and a full power/atmosphere simulation remain outside this plan. Preserve existing other-mode behavior while migrating shared code.

### Recommended selection and order

| Concept | Player experience | Feasibility with bounded scope | Main risk | Recommendation |
| --- | --- | --- | --- | --- |
| Syndicate spy | Notice a covert operation, interfere with preparations, physically intercept a competent human trying to escape | Best fit; medium implementation effort, reduced combat setup cost with current melee work | Investigation becoming arbitrary accusations or a scripted errand chain | Build first; prove one operation from preparation to capture/escape |
| Spreading blob | Suppress a front chemically, sever an exposed feeding connection with melee, and push toward the core | Good fit; medium-high effort; needs explicit object-hit support | Navigation/performance trouble or endless cleaning | Build second as bounded growth over authored connected sites |
| Rogue AI | Remove local capabilities, chemically disrupt its command coupling, physically break it and isolate the core | Feasible at medium-high effort when control is local | Annoying machine lockouts or a disguised sequence of buttons | Build third; reuse Blob's object-hit contract |
| Changeling | Verify an impossible identity, fight the revealed predator, chemically suppress and rupture its regenerative tissue | Melee improves confrontation feasibility; identity still makes this the highest-uncertainty/high-effort concept | Identity corruption, unfair tells, or ordinary thug with extra health | Prototype last; keep only if both identification and fighting are fun |

These are relative effort estimates, not delivery dates. Each includes persistence, co-op, visual integration and playtesting. Broad freeform impersonation and unrestricted Blob growth would move their costs well beyond these estimates. Evaluate a greybox slice before commissioning each full asset set. If only two make it through testing, a good Spy and Blob are a stronger result than four thin antagonists.

## 2. References and how to use them

Use [Paradise's antagonist index](https://www.paradisestation.org/wiki/Main_Page) for inspiration, not as a specification for ChemGame. SS13 roles are often played by humans who improvise deception and respond socially. An NPC needs finite goals, visible preparation, constraints, and reliable evidence to create comparable agency.

The detailed reference pages and verified mechanics are recorded in section 15. Everything in the proposed gameplay and asset sections is a **ChemGame design proposal**, not a claim that Paradise or the current repository already implements it. Create original art and writing that fit the station's existing visual language.

## 3. Current systems worth reusing

Source was inspected rather than relying on the older planning documents or the stale AST graph. Existing behavior and proposed changes must remain distinct.

| Existing source | Useful contract | Boundary for the new implementation |
| --- | --- | --- |
| `src/arc/mod.rs`: `AntagId`, `Campaign`, `CampaignRoster`, `CounterTrackRole`, `CounterSupportApplied` | Campaign identity, progression, authored support and outcomes | Four non-Cult entries currently use generic finales and default department victory. Replace per arc; do not change Cult's explicit support/finale contract |
| `assets/data/station.arc.ron` | All five antagonist IDs, hidden campaign presentation and generic pacing | Old Spy/Changeling/AI/Blob prose and order sequences may be replaced completely |
| `src/cult/mod.rs`, `src/cult/aftermath.rs`, `assets/data/station.cult.ron` | Reference implementation of world objectives, treatment, escalation and persistent residue | Read as an example; do not copy Cult-only ward logic or restructure this recent work as part of an abstraction project |
| `src/showdown/mod.rs`: `RequestShowdown` and confrontation lifecycle | Existing confrontation requests and outcome routing | Current showdown is singular and largely ephemeral. Its generic cleanup and Cult-specific paths need careful ownership checks before new finales use it |
| `src/combat/mod.rs`: `Pursuit`, `Home`, `AggroCooldown`; `src/nav/`; `src/npc_motion.rs` | Shared pursuit, routes, movement ownership and escape behavior | Extend the existing combat/motion path for finite new attacks; never add another independent writer to an actor's transform |
| `src/body/mod.rs`, `src/containers/mod.rs`, `src/hazards/mod.rs`, `src/chem_data/mod.rs` | Real mixtures, doses, statuses, smoke, chemical interactions and held tools | Respect real concentration/volume, range, walls and exposure; a lore sentence does not create a new chemical effect |
| `src/utility_ai/`, `src/threat/`, `src/crew/mod.rs`, `src/social/mod.rs` | NPC decisions, knowledge, reservations, resident identity, ordinary activity and testimony | Use one stable identity and controller. Do not reveal private motives via public dialogue or actor labels |
| `src/analysis_reports.rs`, `src/security_case/`, `src/labels/`, `src/inspection.rs` | Physical samples, immutable reports, provenance, honest instruments and fallible labels | Reports currently measure composition, not DNA or guilt. Add an explicit assay if required; do not overload the existing Rogue Security complaint state machine |
| `src/door/mod.rs`: `Door`, `Corroded`, `decide_door_state` | Proximity opening, temporary EMP fail-open and chemical corrosion | No general AI control network. A new forced-closed state must also be understood by navigation and recovery |
| `src/utility_ai/` Engineering work | Existing service/fault work can provide believable maintenance activity | Abstract maintenance assets are not a simulated electrical grid or atmospheric network |
| `src/net/mod.rs`, `src/shift/mod.rs`, `src/world_state.rs` | Authority, campaign/world persistence, compatibility and replication | Save migration and network compatibility are different jobs. Inspect current formats, not old documentation version numbers |
| `src/menu/mod.rs`: antagonist test save flow; `src/capture/` | Deterministic selection and disposable capture patterns | Extend for controlled scenarios without writing to a real career or changing normal hidden-antagonist selection |

### Active melee capability ledger

The following was confirmed by reading the live working tree and the animation export. No build, gameplay or multiplayer validation was performed for this plan revision. Older assumptions that the player cannot hit back are obsolete.

| Current work | Available behavior | What the antagonist implementation must still supply |
| --- | --- | --- |
| `src/combat/melee.rs`: `MeleeWeapon`, `MeleeKind`, `handle_melee` | Host validates client actor, requested hand contents, target, reach, obstruction and cooldown. Fists, wrench and baton apply immediate damage to a standing `Body` | Explicit object receivers; no fake crew `Body` for fixtures. Nominal reach includes shared target tolerance, so validate visible contact rather than copying a number |
| `src/combat/mod.rs`: `combat_tempo`, `Pursuit::at` | Chemistry changes player swing cadence and NPC chase/attack tempo; incapacitation/pacification stops attackers. Targeted pursuit can follow the offending chemist | `Pursuit::at` is not arbitrary NPC-versus-NPC combat. New committed strike phases and warning floors are opt-in extensions, not already implemented |
| `src/combat/security.rs`, `src/chem_world/mod.rs`, crew casualty handling | Assaults can trigger Security pursuit, reporting and standing consequences; officers target the actual attacking player | Consistent evidence-based intervention rules for replacement arcs. Current marker-based melee exemptions and chemical authorization do not form a shared justification policy |
| `src/utility_ai/medical.rs` | Medical admission strips pursuit and manages patient ownership | Treatment is neither capture nor campaign defeat. Preserve a new antagonist's durable operation/custody state separately |
| `src/shift/mod.rs`, `src/world_state.rs`, `src/net/mod.rs` | Wrench/baton purchases, item persistence and replication exist | Vendor availability is not a guaranteed encounter loadout; encounter objectives, custody and finite abilities still need persistence |
| `src/player/viewmodel.rs`, `src/stagecraft.rs`, `src/character_animation.rs`, `chem_actions.glb` | Local first-person arms, arm holds, punch/splash/injection takes, remote held-item anchors and action presentation | Hand-aware action consistency, new-enemy attack cues and actual gameplay openings. Cosmetic `Stagger` is not a stun or interrupt |
| `src/containers/mod.rs`: `dress_item_visual` | Non-container pickables use visual children and shared hand attachment | Reuse/extend this adapter for cartridge/gadget/sample props rather than moving authoritative roots or inventing another carry system |

Current player hits resolve before `ActionCue::Punch`; missed attacks do not currently consume a swing or play that accepted-hit cue. No block, parry, stamina, dodge, combo, durability or animation-driven hit detection was found. Do not assume those mechanics will arrive. The viewmodel uses the existing rig; current wrench/baton visuals are textured cuboids, not finished weapon GLBs. Actions are presently authored right-handed despite requests carrying a hand, so production combat presentation must pass a hand-consistency gate first.

Shared NPC notice/attack presentation currently uses Cult cues, and chemical tempo can shorten its strike countdown. The one-second warning floor for **new** enemy profiles below is additional work. It does not authorize retiming Cult or changing the active combat project globally. Reserve protocol revisions at integration time instead of freezing a version number from this snapshot.

Two important traps:

1. `CampaignSync` currently carries the campaign, including information not displayed in the UI. Hiding text is not a privacy boundary. **Do not add a secret Spy identity, Changeling template mapping, future target or evidence truth to a broadly replicated campaign structure.** Persist new private state separately and replicate observable projections only. Existing wire exposure is a separate shared-system issue to assess before changing its contract.
2. `Machine::in_use_by` is occupancy, not an antagonist disable flag. The old siege implementation explicitly avoided machine claiming because it could leave the ChemMaster permanently locked. New interference needs its own bounded state, owner and release rules.

`crates/chem_sim` must remain engine-free. Put station goals, NPC identity, campaign interpretation and target-specific weakness rules in game modules. Add simulator primitives only if they describe a reusable physical effect, with no dependency back into `src/`.

## 4. Rules every antagonist must satisfy

These are acceptance rules for the four replacement designs. They do not authorize changing the current Cult's thresholds, ward gate, recent attack timing, treatments, pacing or finale; propose such changes separately.

### A. The player can understand and change events

**Hints, not instructions (user decision, 2026-09-27).**
- **When:** a report goes out only when an NPC actually perceives the thing (sight with nothing solid between, or hearing for a noisy device). Never at spawn or when a phase starts.
- **What:** it says what that person perceived and roughly where (a room or department, not a marker), in their own voice.
- **Never:** it never names the exact reagent recipe, the exact fixture or the solution sequence.
- **Everywhere else too:** board lines, prompts and close-up inspection text follow the same rule. Inspection may hint at a chemical family or behaviour ("it shrinks from cleaning fluid"), never give a walkthrough.
- **Shared code:** `src/arc/discovery.rs` holds the shared witness check.
- **Applied to:**
  - the Spy (`src/spy/case.rs`);
  - the Blob (`report_sightings`);
  - the Cult (`src/cult/sightings.rs`), where spawn-time announcements are replaced, reload reminders only mention what was seen, and `CultProgress::reported` is saved.

Every consequential act has an opportunity to discover preparation, an observable execution, an immediate intervention, and an aftermath. A radio announcement may explain an event, but cannot substitute for its physical occurrence. Failed or interrupted acts do not produce the same injury/reward as successful ones.

For each encounter, author these fields before coding: actor/source, goal, location, prerequisites, advance cue, commit moment, finite cost, interruption behavior, victim/object affected, evidence left, repeat limit, resolution, and recovery. If an implementer cannot fill them in, the encounter is not ready.

Give at least two practical responses: for example, prepare chemistry versus cut off a route; treat a witness versus independently recover equipment; suppress a front versus sever its source. A second response must change the encounter, not be a different reagent name for the same button.

For required hybrid finales, alternatives concern preparation, approach, timing, treatment source and division of labor; they do not bypass either required contribution. The material changes must be visible: suppressed Blob sheath, disrupted AI coupling, or inhibited Changeling recovery. Normal damage/effects can still create partial progress, but neither chemical damage alone nor repeated unspecialized blows completes those structural phases.

### B. Chemistry remains an expressive tool

Ordinary chemical effects continue to work. Do not make a visually biological opponent immune to every ordinary status so that only one quest mixture matters. Object treatments may have authored categories/thresholds, but must describe their actual function and give visible partial progress and rejection feedback.

Separate medicine for the player/victims, combat dosing, and treatment of an object. Dylovene treating a victim is not automatically an AI shutdown agent, DNA detector, or universal Blob cure. Existing chemicals such as cleaner, thermite and acid are **candidates** for authored interactions; inspect their current effects and availability before assigning them a new purpose. Avoid adding several new reagents when an existing physical effect or a nonchemical action is sufficient.

Every mandatory counter must be attainable at that campaign's entry point. Use starting recipes, explicitly supplied precursor stock, or a discoverable recipe with guaranteed reachable inputs. Measure the whole route: acquisition, manufacture, container, transport and safe application. A recipe existing in `chem.reactions.ron` is not proof the player can obtain it. Never require real-world recipe knowledge.

Required hybrid encounters also guarantee a suitable basic melee tool and a reproducible chemical counter, including an initial usable supply and a reachable replenishment route after a missed window. Vendor goodwill/estrangement cannot block completion. Use stable custody for any supplied tool and recovery replacement; do not create duplicate saleable stock whenever a player leaves/reloads. Ordinary shop weapons remain useful upgrades/alternatives. Chemistry changes an actual condition, not an unexplained permission to do damage.

### C. Pressure has a visible limit

Use simulation time with explicit persisted remaining durations and the game's existing pause semantics. There is no single campaign clock that automatically supplies these guarantees; inspect each update gate and timer. No real-world offline growth or theft. Save/reload must not advance deadlines, refill enemy supplies or reroll away progress. A pause means the game's actual simulation pause; an inspection panel currently leaves the world running.

Initial tuning targets, to be adjusted after live tests:

- In a normal fresh career, let the player complete several ordinary tasks before the first demanding incident. A selected antagonist test scenario may accelerate this deliberately.
- Start with one harmful operation/front/AI attack at a time; permit at most two simultaneous problems only after the player has learned the counter. Count existing minor incidents and ordinary urgent work when measuring overload.
- Give roughly 45–90 seconds of breathing room after a meaningful containment success. This is an initial hypothesis, not a universal global constant.
- A new major hazard needs a readable warning and time to leave. New humanoid attack profiles have at least one simulation second of warning before impact, independent of stimulant acceleration; device discharges start with several seconds. Tune upward from first-person/guest evidence rather than allowing chemical tempo to erase the warning. Cult keeps its existing path and tuning.
- Track persistent **progress** separately from temporary **pressure**. Retreating can cost time or supplies without resetting everything the player already accomplished.
- Do not retain the old blanket three-minute showdown timeout unless a particular encounter demonstrates a fair reason for it. Escapes, attacks, countdowns and losses should be tied to observable world actions.

Early operation prevention can win without waiting for a scheduled finale. Required structural phases are different: their protective sheath, energized coupling or regenerative tissue must undergo the specified chemical and physical changes even if discovered early. Do not gate them on elapsed time, arbitrary clue counts or unrelated side objectives. Persist severed structure and earned damage; temporary chemical effects still expire normally.

### D. Defeat does not ruin the career

Each arc has an explicit defeat condition, advance warning and post-defeat recovery. Loss can mean a stolen objective, an AI completing an operation, or a department overrun. Preserve the chemistry work loop, essential stock access, a safe recovery route and subsequent play. Never wipe career inventory, remove a unique recipe forever or leave basic machines permanently unusable as a routine campaign loss.

Fallout should be local and visible: repairable device damage, recoverable stock, an altered workplace, saved crew, or inert remains. Cleanup is optional after the outcome, bounded, and does not secretly restart the arc. Rewards favor restored service, recovered supplies, information and existing progression rules; avoid mandatory new currencies or permanent stat inflation.

### E. Authority and physical rules agree

The host owns decisions, stock, exposure, claims, deadlines, interactions and outcomes. Clients request actions against stable targets; the host checks campaign, actor, stage, range, wall/line-of-sight, item contents, target availability and whether the action already committed.

Use `(CampaignId, stable content/actor ID, action/incident ID)` or an equivalent stable key. Transient ECS entities are not durable save identity. Duplicate co-op requests may not spend twice, issue two clues, capture twice, clone loot or restart a broken device.

Introduce a small common interaction/consequence seam only when the first arc needs it. Suggested responsibilities are validated interaction, exactly-once commit, public feedback and durable target state. Do not invent a universal antagonist scripting language or rewrite Cult into a generic graph before building a second playable arc.

### F. Level and presentation constraints

Preserve current room shells, doors, stairs, navigation IDs, fixture interactions and ordinary NPC access. Use authored world sites with checked reachability. Where a map marker/parser/placement contract changes, update `assets/maps/lab.map`, `src/lab/tb.rs` and `src/lab/tb_map.rs` together as required by that contract. Verify actual solid brushes and GLB bounds, not only point markers.

Color is supplementary. Distinguish warning, active, vulnerable and spent states by silhouette, movement, pattern and text/audio cues. Use configurable bindings in prompts. Avoid long-held precision targeting, unskippable repeated dialogue, or success that requires one player to stand idle at a panel while a second performs an action.

### G. Solo and co-op balance (user decision, 2026-09-26)

Getting players out of the lab is deliberate: in co-op, some players can be in the field while others keep the chemistry running. Solo must still work. A solo player does lab and field work one after the other, and co-op players do them at the same time. Both follow the same loop.

1. **Lab work prepares for the field trip.** A field confrontation is where chemistry made at the bench pays off. The sedative, restraint or suppressing mixture is made in the lab, carried out and applied in person. For the Spy this is the main chemical role: interception is much easier with a prepared dose than with fists alone. It must never be a mere reagent-name password (see B).
2. **The order window works as a remote control.** The department requests (counter-track) are how a player, especially a solo one, acts at a distance. For example, supplying Security with a sedative lets Security attempt the interception themselves: less reliably and more slowly than doing it in person, but without leaving the lab. Co-op players can instead do it in person. This makes the counter-track the solo route rather than a cosmetic one, and keeps the window central. Every replacement arc should define at least one such request-driven remote action as its support benefit (see section 9, integration seam 1).

3. **Antagonist pressure scales with the number of chemists**, the same way ordinary order pacing already does (`shift::current_rules(.., chemists)`). This covers simultaneous problems (one solo, up to two in co-op), operation work windows and the breathing room after a success. Use the live chemist count, but smooth it so that a guest joining or leaving does not swing difficulty mid-confrontation.

Considered and rejected by the user: unattended/self-running chemistry, warnings timed around finishing lab work, absence-specific recovery rules, and pausing order patience while nobody is in the lab. Do not build these as balance levers.

## 5. Syndicate spy — recommended first implementation

### Fantasy and objective

A professional infiltrator is preparing one theft while using ordinary work as cover. They want a physical restricted assay cartridge from a station research/storage fixture and intend to carry it to an extraction transmitter in Cargo/maintenance. This proposed cartridge is an authored game objective, not an assumption that the old story's vault/disk exists on the current map.

The enjoyable question is **what are they preparing, and where should I interfere?** The player can expose the operation, steal its tools, protect its target, confront the agent or intercept the extraction. Do not make every suspicious customer a Syndicate agent, and do not punish ordinary lawful orders merely for using a chemical a spy might also want.

### End-to-end example

1. A technician reports an opened service cover near the target room. A displaced cover and a small tamper module are present. Approaching during installation can interrupt the operation; arriving later leaves evidence.
2. The player samples residue or examines the device. The finding identifies a technique and an equipment cache/sector, not the criminal's name. An independently witnessed handover or a planted transmitter connects an actor to the act.
3. The spy adapts to one failed preparation: changes the route, attempts a distraction, or delays to obtain a replacement. Supplies and retries are finite. Confiscating their only disruption tool removes that ability from the confrontation.
4. The spy must reach the target, spend visible work time opening it, physically acquire the cartridge and travel toward extraction. There is no off-screen teleport-theft while their actor is elsewhere.
5. During interception, the player uses melee, chemical slowing/restraint, cover or a route shortcut. Recovering the cartridge interrupts the theft even if the spy runs away. Securing the operative and equipment resolves the broader operation.

### States and rules

Proposed private operation states: `Cover -> Preparing -> TheftAttempt -> CarryingObjective -> Extracting -> Resolved`, with `Exposed` and prevention history as orthogonal facts. Being exposed does not conjure the final item or skip travel. In the first slice use one stable operative with a believable service cover; do not randomly convert an essential existing resident or replace their personal story.

The player sees the cover identity until there is a legitimate revelation. Suspicious behavior is a clue, not proof. Use authentic sample/report lineage plus contextual evidence, witnessed tampering, or possession of the uniquely identified stolen cartridge. One conclusive witnessed act can suffice; do not require an arbitrary three-clue score. A reported chemical alone establishes composition, never guilt.

An early lawful search/confiscation, secured target or destroyed extraction transmitter must matter. If both the target and extraction are denied with no remaining plan, resolve or force surrender/withdrawal. Do not require the player to allow a theft so the finale can occur.

### Fighting and counterplay

Use player melee as a primary interception option. Chemical slowing/restraint helps secure the operative; stimulation can help pursuit with its ordinary consequences. Do not give this ordinary human artificial chemical armor to force a boss sequence. Start with shared pursuit/status handling and the opt-in new-enemy attack profile in section 9. Add only:

- **One disruption charge:** a visible preparation/throw and bounded obscuration. It buys the spy a route change but does not blind the player through walls or erase evidence. Use a supported existing effect; no new stealth renderer is required for the first slice.
- **Telegraphed close strike:** a brief committed strike with a clear warning/recovery, used to make escape space. Break range, obstruct the approach or impair the attacker. Shared player retaliation exists; the new NPC committed-phase profile is additional integration work.
- **Escape behavior:** when threatened or after acquiring the item, the spy prioritizes reaching the extraction site over running at the player forever. Carried loot affects their choices. No unlimited sprint, instant disappearance or endless circling.

The initial gadget is a finite authored equipment allotment. Any payload designated `player_only` must come from a real recorded player handoff; the operative cannot fabricate that chemistry. Define the throw's commit frame: before it, interruption keeps the item; after it, stock is spent even if the effect misses or the game is saved/reloaded.

The extraction interaction has visible work/progress, stops when interrupted, and starts only with the actual cartridge at the transmitter. A plain-text warning gives its location and state once detected. Investigating preparation increases this interception window and/or disables a tool; it is not required to unlock all possible opposition.

Win: captive/surrendered or permanently withdrawn operative with the operation disabled and objective safe/recovered. If the spy is neutralized early, authenticate and secure the gear; do not spawn a replacement boss. Loss: the host validates the completed transmission/extraction with the objective present. End the operation and apply a bounded supply/service setback; do not repeatedly steal from the career.

The mandatory solo capture baseline is an explicit reachable **on-site secure interaction** against an incapacitated or surrendered operative. It ends active operation/combat ownership, reconciles the cartridge/equipment and records durable capture once. Security handover is optional support/presentation; an unavailable or busy officer cannot block success. Incapacitation, surrender, Medical admission and secure capture are separate states. A treated captive cannot resume theft; an unsecured patient cannot extract remotely. If an unsecured actor recovers, any permitted return to hostility needs a new warning and the saved finite stock.

Publicly exposed fleeing operatives remain legitimate interception targets without needing `Pursuit`. Use the shared intervention classification for melee, chemical restraint and casualty consequences. A weapon or hidden Spy component alone is not evidence. Surrendered/secured actors lose the hostile-intervention exemption.

### First slice, then content

Slice: one operative, one cartridge, one preparation device, one cache, one extraction site, two legal routes, one disruption charge, one evidence path, one confrontation and save/co-op reconstruction. Then add up to three alternate operations/sites using the same mechanics: bypass a restricted fixture, divert a shipment, or disable a local alarm. Keep these as alternate goals, not three chores in every run.

Reuse illicit contacts only where they genuinely support this operation. Audit `src/antagonist/`, suspicion, raids, resident errands and shared campaign aid consumers before replacing their Spy-specific branches; that module also supports other systems. Never delete the entire illicit-order subsystem merely because its old Spy storyline is obsolete.

### Asset concepts

| Proposed asset | Shape/material concept and gameplay purpose | Required states / scope |
| --- | --- | --- |
| `spy_service_case` | Squat graphite equipment case, reinforced pale corners, removable department sleeve; a narrow concealed antenna is the suspicious detail | Closed, opened equipment, confiscated; reuse one mesh with moving lid. Approximately 0.45 m wide, refine against actual hand/carry rig |
| `spy_tamper_module` | Small clamp bridging two service contacts, paired wire loops, one slow amber indicator; looks installed by a person | Inert, installing, armed, cut; approximately 0.2 m wide; wall mount with an obvious interaction socket |
| `spy_extraction_transmitter` | Folded field relay on short feet, flip-up directional plate, cable to the case; does not look like an altar | Dormant, unfolding, transmitting, interrupted, seized; roughly knee-high; readable rotating/stepped transmission indicator |
| `spy_assay_cartridge` | Short hard-sided sample cassette with distinctive asymmetrical handle and tamper seal | At fixture, carried, dropped, secured; stable ID; explicit hand/grip/offset and dropped pose using shared held visuals |
| Operative appearance | Existing crew proportions and rig with ordinary department cover. Revealed variant removes the sleeve/jacket layer or exposes utility harness | One cover + one revealed appearance; no permanent red glow giving away hidden identity |
| Animation/VFX/audio | Short tamper work, neutral escape strike, palm-sized tool draw, visible disruption toss, weighted carry, injured/surrendered/secured states. Restrained relay chirps and case latches | Reuse current rig/arm holds; grip-proof the case before assuming two-handed carrying. Cosmetic stagger does not interrupt gameplay; cues originate at the real actor/device |

Aftermath: opened cover, cut transmitter and recovered case. Collecting/repairing a few meaningful objects completes cleanup; no repeated residue nodes.

### Reject or reduce if

If testers guess from costume alone, fix the presentation. If they cannot explain the evidence, simplify to a visibly witnessed operation before adding more mystery. If social deception remains weak, keep the **infiltrator/heist** concept and remove elaborate disguise. If the best play is always following the NPC for ten minutes, reveal operation sites sooner and create competing but bounded opportunities; do not increase waiting time.

## 6. Spreading blob — recommended second implementation

### Fantasy and topology

A visible organism expands through service spaces toward valuable occupied areas. The player samples it, prepares useful chemistry, holds a front and cuts a route to the core. Its defining feature is **changing territory and connected supply**, not a stationary object that periodically emits poison.

Implement a finite graph of authored floor, wall and ceiling sites, initially one maintenance sector connected to two department approaches. Each site has a stable ID, valid surface, neighbors, stage, hazard envelope, safe approach and any associated protected route. The graph describes actual connected space. No infection across walls, floors, closed bulkheads or large gaps just because two markers are close. The current twelve-site route starts at the lower maintenance tunnel, climbs the east stair, and forks along the outer hall toward Bridge and Medical. Interior growth waits for its real maintenance airlock to open; a live feeding node can temporarily hold that door open. The core remains below, letting the player defend a department or counterattack down the route.

First slice: approximately 8–12 sites, one core, one supply node and two competing fronts. Full first version: approximately 20–30 sites, one core and at most two supply nodes, subject to profiling and map capacity. These are starting content budgets, not promises that the current map has those placements. Prefer fewer sites with meaningful choices to a room full of repetitive targets.

### End-to-end loop

1. An early patch throbs and lifts an edge before it expands. A survivor/report points to its location; approaching gives direct evidence.
2. A recoverable sample provides the first treatment lead. The first variant has one stable, explained susceptibility. Do not start with random immunities or mutation during combat.
3. Chemically suppressing a frontier buys time. At a designated feeding joint, treatment contracts its regenerative sheath and melee severs the exposed connection. The detached branch withers after a visible interval. Re-clearing surface patches is a choice, not the only progression available.
4. The player chooses between saving a department approach and pushing down the supply route. Severing a supply node lowers the growth/attack budget permanently for that run.
5. With a route open, the player reaches the core. Its attacks have warnings and recovery windows. Chemically suppress the protective tissue, then land validated melee hits on its exposed structure to rupture the core. Both contributions are required; neither chemistry-only damage nor repeated blows against an unsuppressed sheath resolves it. Destroying all peripheral patches is unnecessary.

### Simulation and chemical response

Proposed site states: `Dormant -> Budding -> Active`, with `Active -> Suppressed`, conditional `Suppressed -> Budding`, and destroyed tissue becoming `Spent`. Detached active sites enter `Withering`, then `Spent`. Every living site must connect to the living core through living authored edges. Supply nodes increase that core-connected network's finite growth/attack budget; they are not independent roots. Keep accumulated treatment and permanent supply-node destruction across retreat/reload. A suppression expiry can permit regrowth only from a live core-connected neighbor and only through a new visible budding phase. Destroyed supply nodes cannot regrow.

The following states track the feeding network, not independently removable surface cover. Track surface-hazard activity separately where a patch overlays a structural joint. Supply semantics must be unambiguous:

| Site state | Conducts supply | Grows / attacks | Next opportunity |
| --- | --- | --- | --- |
| Dormant | No | Neither | A core-connected mature neighbor can bud into it |
| Budding | No until maturation | Neither | Interruption suppresses it; maturation connects it |
| Active | Yes while connected to the core | Within the network's finite budget | Suppress temporarily or destroy/sever permanently |
| Suppressed | Retains an existing mature connection; a suppressed bud does not gain one | Neither at that site; downstream connected sites can still act | Cooldown then visible budding/recovery, never instant attack |
| Withering | No | Neither, from the moment disconnection is confirmed | Becomes spent after the visible wither interval |
| Spent | No | Neither | Terminal for this run; growth may take a different surviving authored edge, never pass through this site |

Temporary suppressant therefore buys local time; an actual validated melee severing of a designated exposed feeding joint makes the durable strategic cut. Do not accidentally give a trace suppressant or ordinary patch damage the same branch-killing effect. A suppressed mature connection's recovery animation must not reconnect a previously severed branch. The graph states above describe supply; each designated joint/core also stores its separate sheath suppression and accumulated rupture state.

Run growth on a bounded host tick, not per mesh/frame. Begin around one candidate growth event per 10–20 seconds with a 4–6 second budding tell; tune to the player's actual travel/manufacture time. Use a campaign-seeded decision sequence and persisted event cursor. Save loading cannot roll a new favorable/unfavorable layout.

A proposed surface response table maps actual delivered effects/mixture to tissue damage, suppression or neutral response. Acid/corrosion, heat and a supported suppressant are candidates, not established Blob biology. Define one effective early treatment and one useful alternative before adding a second variant. Chemical-only removal of ordinary surface patches remains valid; designated regenerative feeding joints and the core require their explicit suppression-plus-melee sequence. Wrong treatments have immediate readable feedback and consume only what the player's real application emits; no hidden instant station loss or unexplained total immunity.

Author chemically removable patches as terminal leaf sites or as surface-hazard overlays on a structural site, never as the sole transit conductor of a downstream branch. Clearing an overlay removes that local hazard without marking its underlying feeding joint `Spent`. Every cut that disconnects a supplied branch goes through a designated joint's suppression/rupture contract. Validate this topology rule in authored data so ordinary patch removal cannot accidentally reproduce the strategic severing action.

Use real player/victim exposure for spores or contact injuries. Declare whether a sprayer wets several sites and how its finite dose is divided; a cone must not apply its full contents independently to every site. Connected tissue rules belong in the game module. Do not turn every site into a full NPC `Body` or run all chemical reactions per patch unless profiling demonstrates a need.

### Combat and route safety

- **Front pulse:** raised ridge/contracting pores telegraph a short contact or spore pulse. Step out, suppress it or use the taught protection/treatment.
- **Supply-node swell:** warns that a nearby branch is about to bud. Suppress its sheath, approach the visible joint and sever it to buy a durable tactical advantage.
- **Core lash/discharge:** one clearly oriented attack plus a recovery/vulnerable period. Pressure comes from position and supplies, not from waiting for arbitrary invulnerability to expire.

Melee targets are opt-in object receivers, not `Body`/crew entities. Target and impact feedback must identify the actual exposed connection. A player can suppress one route, strike its joint, retreat and return without losing accumulated rupture damage. If suppression expires before a cut completes, the sheath visibly closes; reapplication reopens it without healing committed structural damage. A severed joint stays severed. Core rupture stops attacks immediately. Do not make the player punch every patch or add a general station destruction system.

Use low floor growth and hazard/cost zones in the first slice, not solid corridor plugs. Existing NPC navigation needs explicit awareness even if the hazard has no collider. Either add a bounded danger-cost/avoidance input or restrict initial hazardous sites to validated areas outside essential NPC routes; do not let crew calmly walk through lethal tissue.

Solid occlusion is a later optional gate. It requires route recalculation, no entity entrapment, a surviving exit, fail-safe despawn/reload behavior and full collider tests. Do not change walkable topology every frame. At least one path between Chemistry, supplies, Medical and the current combat approach stays usable, including player recovery locations.

Win: the chemically suppressed core has been physically ruptured by validated melee hits; all live branches lose support and become inert, and active hazards stop. Loss: a visibly marked critical station site is occupied and held through a warned interval. Cap further growth, resolve the campaign setback, and restore essential passage. Do not require the player to clean every square to resume their career.

### Asset concepts

| Proposed asset | Shape/material concept and gameplay purpose | Required states / scope |
| --- | --- | --- |
| `blob_patch_*` | Three low, chunky lobed silhouettes with a thick rim and sparse pores; pale yellow-green tissue with a darker underside | Bud, mature, damaged and dry/spent through mesh/material state; approximately 0.7–1.2 m footprints fitted per site |
| `blob_link_*` | Short ribbed tissue connections, straight/elbow/end-cap variants; pulse visibly runs toward supplied nodes | Live, exposed strikeable joint, partially cut, severed ends, withering; align to authored edges, no through-wall tubes |
| `blob_supply_node` | Squat swollen reservoir with a rib cage of tissue and two obvious outgoing roots | Feeding, contracted sheath, exposed joint, partial rupture, severed/spent; visibly different from ordinary patch |
| `blob_core` | Low broad three-lobed mass around a contracting central cavity; conspicuous pumping rhythm | Feeding, attack warning/discharge, suppressed sheath, exposed structure, partial rupture, inert. Roughly 1.5–2 m footprint only if the selected space permits safe circulation |
| `blob_sample` | Small sealed existing-style sample vial with an irregular suspended fragment | Collected/analysed provenance; no brand-new laboratory machine |
| Effects/audio | Slow displacement or a few bone/shape-key poses, restrained surface pulse, short spore jet, dried curled edges | No translucent fluid simulation. Sound differentiates budding, attack and supply loss; pooled effects and distance culling |

Create a modular family sharing one or two small material atlases; state/material changes must be instance-local. Use inexpensive rigid/chunked deformation before procedural meshing. Avoid visual roots crossing a doorway unless the actual site/edge occupies it. Spent tissue should look safe before the player touches it.

**Current asset and animation pass:** `assets/3dassets/build_antagonist_props.py` generates editable `antagonist_props.blend` and seven original GLBs. Spy has an assay locker, tamper clamp, field relay and carried cartridge. Blob has a core, structural joint and surface membrane with restrained uneven lobes, folds and crooked tapered tendrils in an opaque, limited palette. Blob instances mount on floors, walls or ceilings. `validate_antagonist_props.py` checks Blender reimport, materials and bounds. `build_blob_trace.py` creates broad branching pixel-painted growth and irregular goo pools using the same decal method as Cult floor markings; authored routes cover the lower tunnel, stair treads and risers, upper hall wall and ceiling, and both airlocks. Client-side motion gives budding growth, staggered low-amplitude breathing, a faster core double beat during the attack warning, chemical contraction/recovery, and withering collapse. The replicated interaction target remains stationary. This pass does not include bespoke skeletal/shape-key clips, sound or a sample vial; assess those against live playtest rather than adding spectacle by default.

### Reject or reduce if

If the player spends most of the encounter clearing the same sites, strengthen disconnection, make suppression last longer and shorten routes. If spread remains a navigation bug source, keep an authored finite infestation with branch progression and abandon free spreading. If even that is only janitorial work, retain Blob as a smaller station incident rather than a main antagonist. Do not compensate with a larger health bar or more patches.

## 7. Rogue AI — keep its control local and its attacks physical

### Fantasy and goal

The station observes the player and turns selected equipment against them. The player learns which relays give it each capability, removes those capabilities, and physically isolates the core. It should feel like fighting a calculating opponent whose reach can be dismantled.

Give the AI one concrete campaign goal: take control of a protected station command link through a prolonged, observable synchronization at its core. Its attacks protect that operation. The local fault phase precedes an announced takeover phase; a bar/time display is appropriate once the process is discovered. Do not imply that a full station electrical grid, atmosphere simulation, law engine or camera-view system already exists.

The **command link is the core's physical coupling**, not an undefined extra relay. Synchronization starts only after the takeover warning/lead has been delivered and its stated grace period ends. Chemical disruption disables the coupling's energized protection and pauses synchronization for its duration. Valid melee tool strikes then accumulate permanent structural break progress. Once broken, synchronization cannot resume; a deliberate isolation interaction completes shutdown and resolves the arc. Persist remaining synchronization, temporary disruption, structural damage and isolation separately. With all weapon relays removed, the coupling remains reachable and chemically disruptable; the player must not need a surviving attack to open access, and a safe maintenance opening must not bypass the disruption requirement. The first greybox tunes the warning/window around a measured solo preparation-and-travel route.

First slice uses one Engineering/maintenance area, two relays, one core, one visible monitoring fixture and two attacks. Full first version may add a third relay/sector if the first two produce different choices. No drones, cyborg army, portable turrets or global door lockdown in the minimum scope.

### End-to-end loop

1. A machine or vent performs a clearly wrong local action while its status panel reports normal. The physical device has a visible fault/override cue, and the witness names its location.
2. A reachable mechanical bypass stops this first hazard without advanced chemistry. Inspection reveals that an external relay is commanding it.
3. Discovered connections show which relay powers surveillance, vent discharge or a floor discharge coupling. The player chooses the capability they most want to remove.
4. Disconnecting a relay has a persistent world effect: the corresponding camera stops tracking or its weapon goes quiet. A hostile action cannot silently reconnect it. Ordinary Engineering repairs distinguish a deliberate safety isolation from a fault needing repair.
5. The core is physically approachable early, but surviving relays make its defense harder. There is no arbitrary requirement to switch off every relay if a prepared player can exploit the existing opening.
6. The player chemically disrupts the energized command coupling, uses validated tool strikes to break its exposed structure, then deliberately isolates the core. An ordinary use interaction cannot skip the disruption or break. The remaining hostile devices immediately release their overrides; local broken hardware remains for optional repair.

### Attacks and counterplay

| Attack | Observable preparation | Player response | Bound |
| --- | --- | --- | --- |
| Tracked floor discharge | A camera pivots; an equipment capacitor opens; a narrow footprint marks the last observed position and then stops following | Break camera line-of-sight before lock, move after lock, disrupt the source, or isolate its relay | Cannot target private live coordinates through walls; one committed footprint per charge |
| Vent burst | Louvers open, directional intake sound changes, marked outlet/cone warns of the burst | Leave the cone, use real cover, pull the local bypass or isolate the vent relay; treatment deals with actual exposure | Finite burst and cloud lifetime; no simultaneous trap-door closure |
| Core approach and disruption | Defenses recover; the coupling's energized protection is visible, then its plates separate after chemical disruption | Approach, disrupt the coupling, strike its exposed structure with a melee tool, then use the isolation handle after the break | Disruption is temporary; structural damage and completed isolation are durable. Mere access to the handle is not a bypass |

Begin with a several-second device warning, a finite active period, and an explicit recovery gap. Use at most one attack during the teaching incident and at most two compatible attacks in a later encounter. Do not layer a hazard over every safe position, or restart targeting immediately after the player recovers from collapse.

EMP is an existing interaction candidate for temporary interruption; the current door effect fails doors open. Inspect dose/radius and production availability. A coolant interaction on a hot coupling is additional authored object behavior, not automatically supplied by the word "cold" in a reagent description. Peripheral hazards retain manual baseline bypasses. **The final coupling requires chemical disruption and actual melee tool strikes before isolation**; a mechanical-only core shutdown is no longer part of this plan. Teach the chemical effect through visible loss of energized protection and guarantee its supply/replenishment plus a basic tool. Do not add a new weapon family or a reagent-name password.

The stated cone and cover rules require new scoped hazard geometry. Current ordinary smoke exposure and electrical pulses use radial distance without these cover checks. Add an antagonist-owned attack envelope/occlusion adapter for the new emissions, with finite chemical payload/exposure accounting. Do not globally change Cult smoke or all existing electrical hazards to achieve AI counterplay. Test inside/outside the committed footprint and blocked/unblocked exposure against actual solids.

### Device ownership and navigation

Proposed control state is a short-lived `HostileOverride` associated with a campaign, device, capability and expiry. Device selection is an authored allowlist. Every override has an explicit manual recovery and cleanup rule.

For doors, if added after the prototype: structural breach, manual safety release and EMP fail-open take priority over hostile closure. Manual release must be reachable on both sides. Reject closing onto a body or invalidating the final safe route. Existing `NavGraph` connectivity does not automatically respond to a `Solid` appearing on a door; implement route-aware exclusion/replanning before enabling hostile closure. Skip this feature entirely if it adds more frustration than tactics.

Core chemistry production and access to essential stock remain usable. Do not commandeer the ChemMaster through its occupancy field. Temporary interference with nonessential devices must explain its duration and recovery in-world and never consume a player's batch without an actual validated physical interaction.

Win: chemical disruption and validated tool strikes have broken the command coupling, followed by completed physical core isolation, written once through the campaign outcome path. A missed disruption window leaves partial structural damage intact and permits a replenished retry. Loss: warned synchronization completes while the core and unbroken command link remain active. Resolve to a bounded service/supply disruption and release hostile control so the next campaign is playable. Device leases clean up on victory, loss, map/session exit and campaign replacement, not only while the active AI update loop runs.

### Asset concepts

| Proposed asset | Shape/material concept and purpose | Required states / scope |
| --- | --- | --- |
| `ai_relay_cabinet` | Slim station wall box with three offset ceramic fins, a thick indicator strip and a large mechanical isolation handle | Normal, overridden, charging, disrupted, isolated; roughly 0.5 m wide; shape/handle position communicates isolation |
| `ai_monitor_bar` | Angular double-lens bar on a visible short pivot, integrated into the existing camera family | Searching, tracking, target locked, blind; pivot animation, no live rendered camera feeds |
| `ai_discharge_coupling` | Low pedestal or floor-edge box with separated insulated plates | Idle, charge, release, recovery, isolated; links visible equipment to a clearly limited floor threat |
| `ai_vent_bypass` | Existing grille language with oversize collar/lever | Closed/open bypass, overridden shutters, safe release; no whole room replacement |
| `ai_core` | Asymmetric stack of dark server slabs, pale ceramic spacers and a clearly designated strikeable command coupling | Sync/energized, chemical disruption, exposed target, partial break, broken, isolated. Approximately 0.8 m wide and 1.6 m high if the room permits circulation; target bounds match the visible coupling |
| UI/audio/VFX | Local symbols for watching, charging and isolated; short cabinet clicks, capacitor rise, directional vent cues, quiet shutdown | Text/pictogram equivalent for each cue. No continuous station-wide buzz, required voice performance or full-screen hacking UI |

Aftermath is a powered-down core and a few isolated devices awaiting repair. Do not repaint the whole station or overwrite persistent Cult residue.

### Reject or reduce if

If the encounter is mostly visiting terminals, build one better positional attack before adding sectors. If players cannot infer what a relay controls, make its connection and resulting loss of capability visible. If the AI remains interesting only by locking basic equipment or producing unavoidable damage, drop that version. A localized rogue control-system incident is an acceptable fallback; do not force it into a major campaign.

## 8. Changeling — conditional prototype, not a promise to ship

### Fantasy and scope

Something has borrowed a familiar face. The player establishes that the identity is false, helps the victim, forces the organism into the open and contains a finite regenerative threat. Its appeal has two halves: **fair identification** and **a threatening physical reveal**. Either half failing is grounds to postpone it.

Minimum scope: one distinct impostor actor, at most two authored appearance templates, one living affected victim, one tissue clue, one reveal, one biological strike and one regeneration allowance. No player impersonation, arbitrary crew copying, quest/relationship copying, headslug, minion spawning, vent teleportation, randomized ability shop or infinite revival.

Use two authored visitor identities for the technical spike if necessary. Ship familiar-resident imitation only after the identity audit passes. The real resident retains their body, canonical identity, inventory and ordinary story; the impostor is a separate actor making a public claim.

### End-to-end loop

1. A recoverable victim and a concrete contradiction introduce the threat. Example: a patient is observed in Medical while a separate witness saw that patient's appearance handling a maintenance hatch. Record locations, times and sources, rather than requiring the player to memorize schedules.
2. Treating the victim yields a useful route or account. A tissue sample is physically present near the interrupted copying/recovery site. Neither a strange request nor a refusal to accept an injection establishes guilt.
3. A small explicit assay or a witnessed transformation confirms anomalous regenerative tissue. The assay names the property/counter, not every disguised actor on the station.
4. The player follows a credible lead, confronts the impostor with verified facts, or interrupts a copying attempt. The creature visibly changes before it can land a damaging attack.
5. The revealed form fights through a deliberate short-range strike with pronounced recovery. Player melee and ordinary chemical effects can incapacitate it; this is not yet permanent containment.
6. On incapacitation/collapse after public revelation, a separate exposed tissue core begins its one possible recovery attempt. Apply the taught chemical suppression, rupture that tissue with validated melee hits while suppressed, then secure it in the reachable containment fixture/case. All three steps are required; this is not striking a downed humanoid body.
7. The result stops further copying, attacks and regeneration. Rescue and containment outcomes remain visible; there is no surprise second organism after the player has won.

For the initial slice, a carefully staged victim incident with a real treatable body is acceptable. Full moving NPC-versus-NPC stalking is additional work: existing pursuit primarily targets chemists. If expanded, copying must require an embodied approach/work action that can be interrupted, and its victim consequences occur only on successful completion.

### Fair detection and identity contract

Current `CrewMember.name` participates in roster recall, social maps, custody and other durable records. **Never implement a disguise by changing this canonical name.** Add a separate public appearance/claimed-identity layer and preserve a stable true actor key privately.

Audit all player-facing identity surfaces: nameplates, interaction text, face/outfit, conversation speaker, radio, order/request ownership, Social panel, witness reports, subtitles and save restoration. A claimed identity can affect what the player sees/hears; it cannot grant the copied resident's inventory, access, relationship rewards, quests, trusted reports or shop behavior.

Witness records store perceived identity, appearance revision, time, place and modality at observation time. A later reveal may connect evidence, but must not silently rewrite old observations into omniscient truth. A guest receives the current public form and discovered evidence; it does not receive the secret template map just to render a label.

The evidence route has a truthful negative control: an ordinary injured, poisoned, anxious or intoxicated worker must not test "Changeling confirmed." Avoid random false positives in the initial version. Reports ignore player-written labels and show measured facts: a genuine sample remains genuine even if mislabeled. Forged IDs, unrelated reports or changed contents fail the relevant provenance/composition check; contamination produces measured/ambiguous results, not fabricated certainty. Losing one sample has a replacement clue route and cannot permanently stall the arc.

Current `AnalysisReport` measures chemistry; it has no DNA-analysis power. If an assay is included, implement one explicitly fictional test against a genuine tissue sample with stable provenance and authored control behavior. Present it through existing analysis/report UI where possible. A new assay panel or laboratory minigame is not needed. The smaller alternative is a witnessed transformation plus an instructive physical tissue clue; defer the assay if it dominates the work.

### Fighting and biological resource

- **Segmented-arm strike:** shoulder/elbow unfolds, attack commits to a short range/direction, then the arm recoils. Use the opt-in new-enemy profile, with a one-second warning floor and actual recovery; current pursuit plus a monster clip does not implement this. Keep the visible arm reach and authoritative footprint aligned without changing Cult's cue or profile.
- **Single regeneration:** an audible/visible tissue contraction consumes a persisted allowance. If suppression expires before rupture, the organism may use its remaining recovery; it cannot reset rupture progress or renew the allowance. If recovery is removed after a failed fun gate, chemical suppression and tissue rupture still remain required for containment.
- **Suppression:** use the game's active `Chilled` effect as the initial taught inhibition on the revealed organism. Its separate exposed tissue receiver accepts the same validated cooling effect with its own finite suppression duration; it is not given a fake humanoid `Body`. No persistent body-temperature simulation is assumed. Teach and test an obtainable source of that effect, including actual delivered/absorbed dose. Do not save an expiring status as a permanent cure.
- **Other chemistry:** sedation, pacification, impairment and damaging mixtures retain ordinary consequences and can help incapacitate the humanoid or create safe access. They cannot substitute for the required tissue suppression and physical rupture unless they genuinely produce the authored suppressing effect. Avoid a single exact reagent-name key; accept the validated effect from supported mixtures.

Ordinary impairment preserves an **unexposed** disguise. The tissue-core/recovery presentation and special containment affordance apply only after a public reveal or valid evidence-backed exposure. An innocent worker and an unexposed impostor given the same sedative show the same ordinary impairment, Medical and consequence behavior; interaction text, missing assault penalties or accepted/rejected containment requests cannot become a free hidden-species scanner. Evidence-backed early exposure can start the same required suppression, rupture and containment chain without waiting for a scheduled boss scene.

The containment action is new explicit gameplay. It requires the **chemically suppressed and physically ruptured tissue**, a reachable open case/fixture and a short interruptible action. Rupture permanently disables that tissue's regeneration; suppression need not remain active after the rupture is complete. Provide the fixture on-site so carrying a full body through the station is not a hidden requirement. The tissue receiver is separate from the incapacitated humanoid's damage/Medical logic but belongs to the same stable organism. Any occupied biomass item replaces its combat representation atomically; no duplicate organism, active Medical patient and sample loot representing the same creature.

Completing suppression and rupture promptly can prevent the first recovery. If the organism recovers once, that allowance stays spent and the next incapacity exposes its tissue with retained structural progress. Spending the allowance does not waive the chemical or melee requirement; cooling remains applicable to the exposed tissue even when it cannot recover again. Counter replenishment keeps a failed window recoverable. If regeneration reads as a cheap reversal, remove the recovery behavior rather than adding more powers or an alternate instant-containment shortcut.

Loss must also be concrete. The organism's goal is to leave with its acquired disguise, preserving itself. Proposed states are `Concealed -> Copying/RecoveringVictim -> PreparingEscape -> Escaping -> Contained/Escaped`, with current public form and combat/recovery status tracked separately. The first slice starts after one authored successful copying incident; a later embodied version enters escape preparation only after a real successful copy. Detection can bring confrontation forward, not manufacture another completed copy.

Escape preparation leaves a visible lead at an authored service/Cargo departure point and issues a warning before travel/work can complete. Persist the chosen departure site/route, remaining preparation/work, interruption cooldown and retry count. The actor must physically reach the site and remain viable, uncontained and in range for the final work. Incapacitation, regeneration or interruption pauses that work; recovery cannot finish escape remotely. Allow at most one retreat/retry after an interrupted departure; after that the exhausted organism remains locatable for confrontation/containment, with no hidden automatic loss. Completed departure resolves failure and removes only that organism's threats. The organism, occupied case and escaped state are mutually exclusive across concurrent interactions and reload. Do not add a colony/breeding simulation just to invent a defeat timer.

### Asset concepts

| Proposed asset | Shape/material concept and purpose | Required states / scope |
| --- | --- | --- |
| Public disguises | Existing rig/outfit/face vocabulary; two templates maximum | Ordinary appearance with no secret glow or different hitbox; model changes preserve authoritative root and collider |
| `changeling_revealed` | Human scale disrupted by one pale segmented forearm and an offset ribbed chest seam; dark taut joints, muted ivory membranes | Revealing, attacking, impaired, collapsed. Avoid Blob's floor lobes and Cult's red ritual imagery |
| `changeling_tissue` | Folded ridged membrane in a sample container, recognizable as neither food nor ordinary blood | Fresh, tested, spent/provenance state; one small mesh |
| `changeling_recovery_core` | Clenched asymmetric tissue knot exposed at the revealed creature's chest, with a distinct strikeable seam | Recovering, cooling/suppressed, exposed, partial rupture, permanently ruptured, contained; separate object target, no mobile head creature |
| `changeling_containment_case` | Squat insulated clamshell with a broad mechanical latch and visible seated insert | Open, occupied, sealing, sealed; around 0.6 m wide, sized to the proposed collapsed biomass, not a full upright body |
| Animation/VFX/audio | Ordinary concealed injury/collapse, one public reveal, arm anticipation/strike/recovery, tissue contraction/suppression/rupture | Reuse rig/locomotion/status reactions; NPC-only monster clips, no first-person monster arms. No arbitrary face morph system, full-screen distortion or hidden silent sting |

First art pass should use mesh swaps and a small accessory rig rather than blend every crew mesh into a monster. Preserve foot contact, action/status priority, collapse behavior and synchronized public appearance for late joins.

### Reject or reduce if

If attacking or drugging every resident is the best strategy, the detection design has failed. If the identity layer requires rewriting most social systems, postpone known-resident copying or the whole antagonist. If combat is merely a faster Cult guard, fix the attack/recovery choices before adding powers. If familiar-face horror does not survive the restricted scope, it is reasonable to let Changeling go.

## 9. Shared implementation design and file ownership

Names in this section are **proposed**, not existing APIs. Prefer a current equivalent if the checkout has acquired one.

### Per-arc modules and state

Use dedicated modules, for example `src/spy/`, `src/blob/`, `src/rogue_ai/`, `src/changeling/`, registered through `src/main.rs`. Split state, authored data, interactions, presentation and tests only as complexity warrants; do not create empty abstractions to match this list.

Suggested authored data: `station.spy.ron`, `station.blob.ron`, `station.rogue_ai.ron`, `station.changeling.ron`. Keep `station.arc.ron` as selection/support/summary configuration. Rich objectives belong in their arc's data. Explicitly define and validate marker IDs, device/site graph references, allowed templates, support effects, stock/ability budgets and treatment predicates.

| Private durable state | Public projection | Important invariant |
| --- | --- | --- |
| Spy: phase, true operative key, objective custody, gadget stock, target/route choice, extraction progress, evidence provenance, public intervention grounds, surrender/secured state and Medical ownership | Cover appearance, witnessed activity, discovered operation sites, visible device/cartridge state and justified restraint prompts | One cartridge, one operative, finite gadgets; stopped attempts do not complete remotely; treatment is not capture |
| Blob: phase, site states, live feed edges, seed/cursor, growth budget, timers, exposure history, temporary sheath suppression, permanent joint/core rupture and severed edges | Current visible patches/links, sheath/exposure/rupture states, attacks and discovered front summary | Disconnected branches cannot grow/attack; suppression expiry cannot repair a severed joint or erase rupture progress |
| AI: phase, device capability ownership, discovery, last-seen targets, cooldowns, overrides, synchronization progress, remaining disruption duration, coupling damage and isolation state | Observed device state, committed attack footprint, discovered capabilities and visible coupling condition | No omniscient aim or orphan device locks; broken coupling cannot resume sync; isolation persists |
| Changeling: true key, template mapping, current form revision, public exposure, victim state, tissue provenance, suppression duration, rupture progress, recovery allowance, containment, escape site/route/work/cooldown/retry | Claimed identity/current form, perceived testimony, confirmed observations, publicly revealed tissue state and warned departure | Identity never becomes another resident's custody/social identity; one organism; full rupture permanently prevents regeneration |

Every state is keyed by `CampaignId` and has a data/schema version. Store remaining durations with a declared clock policy, not host wall-clock timestamps. Publish only presentation facts that peers need. Public facts being held by all co-op peers is fine; secret actor assignments and future choices are not presentation facts.

Do not send the whole hidden Blob topology/undiscovered core location as a UI convenience. Replicate world-visible site presentation where necessary, and discovered connections as shared evidence. Bound chemical replay protection to active exposure lifetimes or monotonic commit cursors. Persist accumulated damage and the minimal replay state, retire settled records, and prove a long spraying session cannot grow the save ledger without limit.

### Integration seams to prove incrementally

1. **Support has a consequence.** Set each replacement arc to `SupportOnly` when its physical resolution is integrated. Consume `CounterSupportApplied` for an actual benefit: information, a supplied treatment cache, a protected route or a disabled capability. The current support-only contract removes legacy automatic plot reduction, so explicitly implement and display the replacement benefit. Bank unused support if its target has not appeared. No wasted order, no automatic victory.
2. **Module-owned finales.** The current closed `ShowdownForm` and generic cleanup are not a general boss engine. Prefer an additive module-owned finale lifecycle with explicit campaign ownership and `arc::finish` as the single outcome writer. If a shared request/dispatch extension is needed, keep it small and preserve existing Cult scheduling/cleanup behavior. Never let the generic old `Assailant`/`Siege` and the replacement module run together for the same arc.
3. **Measured chemical hits on objects.** Current cone targeting selects bodies; existing world corrosion is not an accumulated volume damage model. Extend a common validated delivery path to reactive devices/tissue. It must distribute finite emitted solution across actual hits, assign an exposure ID, account once, validate occlusion, and produce immediate feedback. Test mixed body/object hits and puddles. A standing puddle cannot reapply a full original dose every frame. Do not invent a second inventory/consumption system in each antagonist.
4. **Explicit melee receivers.** Extend the active melee path to opt-in antagonist objects: feeding joints, Blob core, AI coupling and revealed tissue. Reuse actor/hand validation, held-tool lookup, authoritative range/obstruction checks and cooldown ownership. Resolve one accepted strike against one eligible receiver; a tissue child plus its humanoid parent must not receive duplicate damage. Objects keep their own damage/state rules and do not acquire a fake `Body`, Medical eligibility or assault consequences. Ordinary fixtures remain outside this receiver set. A chemical opening changes receiver vulnerability; neither a nearby interaction button nor a cosmetic swing counts as physical damage. Show why a blocked/protected hit failed without revealing an undiscovered target through a wall.
5. **Consistent intervention consequences.** Define a bounded policy for these new actors that melee, harmful chemical exposure and casualty handling all consume. Distinguish innocent/suspected, publicly exposed and fleeing, actively hostile, surrendered, and secured states. A hidden antagonist component, a held weapon or ordinary incapacitation is not proof; legitimately exposed fleeing actors can be intercepted without requiring an active `Pursuit`. Surrendered/secured actors regain protection. Preserve valid self-defense and evaluate it separately from proof of the covert operation. Attach public grounds to observed events/evidence with provenance. The current same-room/distance assault witness helper lacks an occlusion check and is insufficient by itself for conclusive new evidence; use validated perception/line of sight. Preserve the Cult's current adapter and behavior. This is not a general law simulation.
6. **Opt-in enemy attack profiles.** New Spy/Changeling committed strikes need authoritative anticipation, a committed target/footprint, impact validation and real recovery. Keep their warning at least one simulation second even at maximum chemical tempo; tempo may change chase and cadence, not erase the warning. Actual incapacity interrupts attacks; cosmetic `Stagger` alone does not. Use neutral per-enemy cues so ordinary strikes do not borrow Cult presentation. A held `MeleeWeapon` does not currently set NPC `Pursuit` damage automatically: explicitly bind an equipped-weapon profile if disarming is intended to change it, or document the creature/unarmed profile. Do not add player parry, stamina, combos or animation-timed player damage as an incidental prerequisite, and do not retime existing Cult enemies.

Keep common code limited to those demonstrated needs. Each antagonist owns its win/loss conditions, escalation and residue. Cleaning up one arc must not globally remove another module's components, erase old Cult aftermath, or strip pursuit from unrelated residents.

### Medical, incapacitation and durable capture

`Body` collapse, chemical incapacity and removal of `Pursuit` are not capture or campaign victory. Give the Spy an explicit on-site secure action with validated access and suitable incapacitation/surrender conditions; it must work solo without waiting for Security. Persist the resulting custody independently of treatment. During Medical transport/treatment the operative cannot advance theft/extraction remotely; a secured patient remains secured after recovery. An unsecured patient may resume only through the operation's declared, visible recovery transition, never because a missing pursuit component was recreated blindly.

An unexposed Changeling receives the same visible injury, treatment and social handling as an ordinary resident. After public reveal, the separate tissue receiver remains arc-owned through Medical/cleanup transitions, while the actual victim can receive normal care. Its suppression, rupture and containment are not inferred from humanoid health. Do not make these finales depend on attacking a collapsed humanoid: use the explicit object receiver and leave broader downed-body combat rules to their existing owner. Save/load and co-op must restore these distinctions before any operation timer resumes.

### Campaign pressure and presentation

The old generic plot drift must not independently lose a fully contained Blob encounter or create a siege during an AI core fight. Current `showdown::arm_showdown` automatically arms at the shared plot threshold, and `arc::resolve_campaign` automatically resolves at maximum plot. Add a narrowly scoped lifecycle policy/equivalent dispatch that opts each replacement arc out of **both** paths when its module is enabled. Preserve Cult's current policy and existing other-mode semantics. Only the replacement module validates its physical outcome and calls `arc::finish`.

Scope replacement lifecycle, readiness, support definitions and unresolved-legacy conversion to **`Mode::Chemist` plus the selected `AntagId`**. `Mode::Antagonist` retains its current effective data/behavior until a separately scoped migration. Do not replace shared RON support/outcome definitions globally and then assume the mode is unaffected. A mode-specific effective definition or equivalent dispatch is required.

Choose one authoritative progression driver per replacement arc. Recommended: keep the shared reveal/outcome spine and let physical events plus bounded background preparation drive its pressure. A fallback timer can expose an actionable lead if the NPC cannot find a valid opportunity; it must not fabricate a completed harmful act. Plot reaching its maximum can intensify a warned operation, but cannot itself substitute for extracting a cartridge, completing synchronization, escaping, or occupying a critical site.

Use the standing board/current case presentation for a concise entry containing: observed problem, location/source, current consequence, and one actionable lead. Show fact versus suspicion in words; avoid a "73% guilty" meter. World cues establish the threat first. Radio, subtitles and board agree with actual state and offer recovery guidance after a setback.

Existing minor/resident antagonists remain separate actors/systems. Define availability/exclusivity for selected operation actors and pressure budgets so their actions cannot hijack a required witness, duplicate a visitor, or stack a new major emergency on an incapacitated player. An essential service must have a fallback access route if its usual resident is the chosen victim.

### Save, load and compatibility policy

- Preserve Cult saves, current progression, allegiance/conversion state, assets and `CultAftermath` exactly under existing semantics. No opportunistic Cult migration.
- Preserve resolved non-Cult outcomes and career rewards/history. They remain historical completions; replaying a replacement arc uses a new `CampaignId` as normal.
- New replacement campaigns save their private state through a cohesive persistence bundle plus public reconstruction after `MapReady`. Persist operation custody, finite resources, public intervention grounds, permanently completed interventions and action progress. Store remaining temporary suppression/disruption separately from accumulated physical damage, permanently severed links and secured/contained states. Expiry may close an incomplete opening; it never repairs earned structural damage. Resolve references from stable content IDs. Reuse the active weapon/item persistence work rather than creating antagonist-only weapon copies.
- For an **unresolved legacy** non-Cult arc, perform a versioned, one-time conversion when that replacement ships. Retain the antagonist ID/campaign history and earned support as banked preparation. Start at a safe actionable investigation/preparation state with a grace interval; do not reinterpret old positional objective bits as new site completions or materialize an already-completed theft. Explain that the active operation has been reconstructed. If old data cannot map safely, use that same documented safe restart policy for the active arc only, never reset the career.
- Reconcile outstanding accepted legacy campaign requests as well as completion flags. Requests restored from the world save may still refer to old authored step positions. Cancel obsolete undelivered requests without penalty, leave prepared player stock untouched, and issue the new equivalent only when applicable; delivered credit becomes banked preparation once. Never reinterpret an old request as a new benefit just because its index matches.
- For new saves mid-finale, restore durable health/progress, spent charges, possession and remaining temporary effects using the declared simulation clock. In-flight cosmetic projectiles/attack windups may be cancelled and restarted in a non-damaging warned recovery state after load; declare this policy and test it. Reload must never renew a used regeneration/gadget, erase partial rupture, undo a relay cut or turn an expired suppression into permanent vulnerability. Restore public intervention grounds without projecting private identities. Do not claim the existing Cult finale already provides this exact policy.
- Missing authored markers/changed content must produce a diagnostic and a safe suspended/recovery state, not a prop at `(0,0,0)`, an unwinnable deadline or a permanent lock. Validate all shipped definitions before selecting them.
- Bump the current network protocol revision for incompatible component/message layouts. RON defaults do not make positional postcard wire layouts compatible. Test old supported saves separately from current wire round trips.
- Cleanup/release runs even after the active campaign gate turns false: outcome, replacement, reload, session exit and actor removal all release owned reservations, device overrides and temporary hazards.

**Critical-item ownership:** current progress and world saves are separate. Make the world-item snapshot the sole owner of existence and physical custody for cartridge, tissue samples and occupied containment cases. Private campaign state references their stable IDs; it cannot independently respawn a second item when its expected phase disagrees. Reconcile only after both world restoration and campaign restoration are complete and map/actor owners exist. Store authoritative transfer/completion facts with the item's durable record where needed, and derive the phase correction from that record. Use a shared snapshot generation (or the repository's equivalent consistent-save mechanism) to detect mismatched saves; enter a safe recovery state with no advancing deadline instead of guessing or duplicating stock. A deliberately missing/lost clue uses an authored replacement with a new sample ID, never an accidental clone. Test repeated load and disconnect while carrying each critical item.

### Rollout and concurrency

There is currently no separate antagonist readiness flag in selection. Add a minimal development/availability gate if needed so unfinished replacements can be forced in debug without entering ordinary random selection. Keep stable `AntagId` values and save keys. Do not enlarge `max_active` beyond one.

One integrator coordinates shared `arc`, `showdown`, `net`, save/load, `main`, map parser, chemical-delivery and combat receiver changes with the active owners of those files. Treat the current melee work as a dependency to consume, not code to replace; agree the smallest extension before editing it. Other agents may independently implement an assigned arc module, tests or asset source in agreed files after the shared contract is written. Never assign two agents to the canonical station `.blend`, its manifest or exports simultaneously. Apply the same single-writer rule to the chemistry action `.blend`, animation generator/manifest and exported GLB. Re-read dirty diffs and refresh the capability ledger before each packet; do not freeze a protocol revision, signature or animation layout from this planning snapshot. A usable consumer contract is sufficient to begin the Spy slice; the entire melee project need not be declared finished.

## 10. Asset production specification

The per-antagonist tables are concept briefs, not completed concept art or final budgets. The implementing art pass must inspect the actual current station and crew assets before modeling. A rendered turnaround/contact sheet should precede production approval of a new silhouette. Use greybox props while proving the encounter; do not spend the whole first pass on polished antagonist models.

### Common visual language

Follow `assets/3dassets/station_starter_kit/README.md`: original restrained geometry, clear silhouettes, dark machine faces, limited accent colors, and nearest-filtered station pixel materials. Existing hardware uses 128×128 repeating textures at roughly 64 texels/m; keep comparable density rather than adding isolated high-resolution realistic props.

Distinct families:

- Spy: ordinary professional equipment, slate cases, small amber indicators; concealed utility rather than obvious evil costume.
- Blob: opaque olive/cream tissue and slow inflation, surrounded by pixel-painted pools and branching growth across floors, walls and ceilings.
- AI: dark stacked hardware, pale insulation, mechanical handles and deliberate directional signals; machine movement rather than a disembodied red eye.
- Changeling: recognizable human proportions broken by a single asymmetric biological feature; pale ridged tissue, sharp joint anticipation, no Cult rune language.
- Cult: leave its existing palette, silhouette, rune assets and presentation intact.

### Production contract for every new gameplay prop

Record a stable asset ID, purpose, proposed runtime path, editable source/generator, material set, dimensions, orientation, pivot, visual bounds, simple collision envelope, named sockets, visual states, animation names, sound/VFX associations and release classification. Placeholder names in this plan may change before saves depend on them; published stable IDs require migration thereafter.

Use metre scale. Blender source is +Z up with -Y working/front; exported GLB is +Y up and +Z working/front. Keep the gameplay/replicated root at identity scale; place the visual under it. Wall fixtures sit on actual wall backing with reachable controls. Collision is deliberately simple and code/map-owned; detailed mesh bounds are not automatic gameplay colliders.

Animated station props such as Blob bellows/tendrils and AI couplings may stay in the station-kit export family. Document their own named clips/morph targets and runtime animation binding, and verify playback on host and guest. They need not use the humanoid rig and must not silently lose animation when exported as fixtures.

Characters reuse the current rig and the shared animation manifest in `src/character_animation.rs`. Animations are in place and cannot move authoritative roots. Inspect `docs/chemical-character-animation-plan.md` for action/status/collapse precedence and existing effect clips. Preserve visible chemistry reactions instead of letting an antagonist's attack loop hide sedation or collapse.

### Combat asset and presentation contracts

- **Carried props:** record supported hand(s), grip/socket, front axis, grip offset, wrist clearance, dropped orientation and any occupied off-hand. Reuse `dress_item_visual` and the existing hand/held-item path for weapons, cartridge, gadgets and samples. Prove the intended one-hand or two-hand pose in game before producing variants. The current weapon visuals include simple textured cuboids; this antagonist pass need not duplicate a full general weapon-art replacement.
- **Strikeable props:** author explicit target bounds and reachable contact surfaces alongside the mesh. Decorative bulk is not a damage target. The Blob joint/core, AI coupling and tissue knot each need distinct protected, chemically opened, partially damaged and permanently broken states, with a visible reason for a rejected strike. Use shape/movement as well as color; a thin seam must be readable from normal camera distance.
- **Authority and cues:** document which authoritative transition starts each anticipation, impact, suppression, rupture and recovery effect. Attach positional sound to the actual source and successful-contact feedback to the validated hit. Clips and root motion do not determine gameplay damage. Do not present cosmetic stagger as a reliable stun or promise a block/parry that the combat system does not implement.
- **Hands and action clips:** the inspected input accepts either hand while punch/splash/inject actions are presently authored on the right. Resolve this with the active animation owner before accepting new hand-dependent assets: carry requested-hand information through the cue/presentation path and supply or mirror valid clips as appropriate. Do not let a left-hand hit permanently animate as a right-hand action. Validate skeleton/channel compatibility, finite keys, root stability, clip names/durations and export coverage for the action library; existing effect-clip checks are not proof that every new action is covered.
- **Both camera views:** verify local first-person hands and third-person/guest-held props separately. The viewmodel is local presentation, not an extra replicated actor. Check grip/anchor alignment, close-wall clipping, normal camera visibility, off-hand chemical use, movement impairment/tempo and collapse precedence. New Spy strikes and Changeling arm attacks need readable anticipation and actual recovery on the observer's rig; do not add first-person monster arms.

State variation should use moving parts, a small number of discrete meshes and instance-local material changes. Never recolor a shared material handle and accidentally change unrelated station/Cult instances. Prototype budgets: a few prop families per arc, one humanoid reveal variant where necessary, a handful of action clips, and pooled short-lived effects. Set concrete triangles/draw-call budgets from the comparable current assets and loaded-scene measurements; do not pretend an arbitrary polygon count proves performance.

### Authoring and integration sequence

1. Select proposed sites in the actual map; measure footprints, eye-height readability, floor/wall backing and safe approach. Candidate areas in this plan are suggestions, not verified placement coordinates.
2. Produce greybox encounter plus a small silhouette/material contact sheet. Confirm both gameplay and style before detailed modeling.
3. Choose a dedicated source/generator or an additive station-kit builder. **Do not run the baseline full-kit generator over recent work.** Follow the current additive export process and keep all writes to the canonical source/manifest/GLBs serial.
4. Export props into the appropriate existing runtime tree (`assets/3dassets/station_starter_kit/glb/` for station props; current character export tree for rigged actors), register visual IDs and any map markers, and update source/manifest metadata.
5. Register public visual components in `src/net/mod.rs`; adding `Replicated` alone does not serialize arbitrary component data. Check a joining guest can dress each state with locally loaded assets.
6. Update/verify `release/assets.ron` classification for runtime exports, source files and preview exclusions. Use original or documented reusable audio; update current credits/provenance records for added sound. No encrypted packaging or release publishing is needed for this work.
7. Run source/GLB validation, then capture actual in-game approach, combat, impaired and aftermath views. A Blender render alone does not validate visibility, targeting, collision or multiplayer dressing.

For each arc, deliver a catalog/contact sheet, an asset manifest or additions to the current manifest, editable source/generator, runtime exports, animation/state list and a placement ledger. Include screenshots at normal gameplay distance, not only close-up beauty shots. Record absent/unpolished assets honestly.

## 11. Execution packets for another agent

Execute in the recommended order, except where the user explicitly requested a parallel debug-forced prototype. Finish an integrated slice and evaluate it before broadening content. Every packet ends with changed-file list, checks/results, live evidence where applicable and remaining limitations. Checked boxes mean the stated implementation or automated proof exists; unchecked boxes remain work or live acceptance gates.

### P0 — protect baseline and define lifecycle ownership

Dependencies: none. Owner: integrator.

- [x] Read current `AGENTS.md`, staged and unstaged/untracked diffs, Cult code/data, this plan and relevant save/replication contracts. Record baseline revision, files already in flight and the current melee/animation owner. Refresh the melee capability ledger against executable source; do not assume the index contains the active work. *The original inspection is recorded in the reference ledger; rebaseline before each implementation pass.*
- [x] Identify existing Cult regression coverage and capture/replay entry points. Do not modify Cult to conform to new-arc rules. *Done: no Cult code changed; the full suite, including `cult::`, `arc::` and `showdown::`, stays green.*
- [x] Add the smallest replacement lifecycle/availability policy needed to prevent generic auto-finale, auto-resolution and double spawning for an enabled replacement. Preserve current Cult and other-mode defaults. *Done: `arc::ArcLifecycle`.*
- [x] Define stable campaign/objective IDs, private state persistence/public projection pattern and cleanup ownership for the Spy slice. Add only the shared seams it immediately uses. *Done: `spy::SpyState` (private, `progress.ron`) plus replicated `SpyDevice`/`AssayCartridge`/`CarriesCartridge`.*
- [x] Identify old Spy-attributable sting, story, aid and request effects before running the new operation. Gate/map those effects and any pending broadcasts/orders for the replacement chemist campaign without disabling ordinary contraband systems. Do not wait until P2 to stop competing legacy effects. *Done: see ledger. The sting is generic contraband and stays.*
- [x] Write a short implementation ledger linked to this plan: packets, assumptions, exact feature flags and current evidence. No large unrelated NPC/arc refactor. *Done: section 16.*

Exit: a forced replacement test campaign can run its own lifecycle without changing Cult or inadvertently winning/losing at generic plot thresholds. Ordinary selection cannot enter an incomplete replacement.

### P0A — consume the active combat contract

Dependencies: P0. Owner: integrator coordinated with the active melee, Security/Medical and animation owners.

- [x] Confirm current hand/tool selection, range/obstruction/cooldown validation, chemical tempo and public cue interfaces. Record working capabilities versus remaining extensions; consume the shared player combat path without replacing ongoing work. *Done: recorded in ledger.*
- [x] Add the narrow new-antagonist intervention policy shared by melee, harmful chemistry and casualty handling. Prove innocent/suspected, publicly exposed fleeing, active self-defense, surrendered and secured cases; hidden assignment and mere weapon possession are not proof. *Done: `combat::InterventionGrounds`, read by melee and `chem_world`. "Secured" folds into surrendered, because a secured operative is removed.*
- [x] Establish a solo on-site "Secure the operative" action and durable Spy custody; securing removes the operative from objective work.
- [x] Define and exercise ordinary Medical ownership and recovery transitions for the operative; the current synthetic non-resident is not admitted.
  - *Done (2026-09-27): a down operative opens an ordinary casualty incident. They are lent Medical's control state for the stay (`utility_ai::ReturnedOnDischarge`), and Medical collects, beds and treats them like anyone else.*
  - *Treatment is not capture. While Medical has them, the operation cannot advance and the escape strike is withheld. "Secure the operative" still works on the ward, and Medical closes the case when the patient is removed.*
  - *On discharge, Medical hands them back to the operation (`Discharged`), not to the utility AI. They pause for 6 seconds (`SpyOperation::recovering`, saved). An exposed operative first says a warning line (`lines.recovered`) and only then can strike again.*
  - *Automated only: `src/spy/tests.rs` (admission, frozen operation, securing a patient, warned recovery) and `a_lent_patient_goes_back_to_its_owner_not_to_the_utility_ai` in `utility_ai/medical.rs`.*
- [x] Add the opt-in enemy anticipation/commit/impact/recovery contract required by the Spy escape strike. Preserve a minimum one simulation second of warning at maximum tempo, actual incapacity cancellation, committed target validation and neutral cues; leave Cult profiles unchanged. *Done: `combat::CommittedStrike`.*
- [x] Resolve requested-hand versus presented-action consistency for the assets this slice uses and specify the body/object receiver boundary. *Hand-aware player actions (`ActionKind::with_hand`) came from the melee work; Blob object receivers are recorded in P3.*
- [x] Run focused shared-combat/consequence tests and relevant Cult regressions. Document any upstream dependency that is still in flight rather than duplicating it. *Done: 1973 tests pass.*

Exit: a new actor can be intercepted with the existing melee system, produce coherent consequences and be secured. Ordinary Medical ownership for the Spy operative is now built; it still needs a live run.

### P1 — Spy physical operation

Dependencies: P0 and P0A. Primary files: proposed `src/spy/`, authored Spy data, scoped `main/arc/showdown` integration and agreed map markers.

- [x] Build one real cartridge and its custody transitions, operative setup, preparation work, travel, theft, extraction and explicit capture/withdrawal/outcome. *Done: greybox; unit-tested only.*
- [x] Route the operative through current utility/action/motion ownership. Implement interrupted work and finite gadget stock; avoid new free-standing NPC movement loops. *Done: `crew::Errand` walker; tamper and smoke stock are finite and saved.*
- [x] Implement and automate early prevention, dropped-cartridge recovery, secure capture, extraction and cleanup in the greybox Spy operation. The ordinary Spy has no mandatory chemical armor gate.
- [x] Prove real first-person melee, chemical slowdown and combined interceptions in a live run. *Reported passed by the user, 2026-09-30; no logs recorded here.*
- [x] Implement the warned escape strike, exposure-based justified interception and surrendered/secured protection through the shared combat path.
- [x] Exercise actual recovery and decide/implement ordinary Medical treatment ownership for the operative; the current synthetic non-resident is not admitted. *Implemented and automated-tested (see P0A); live run reported passed by the user, 2026-09-30.*
- [x] Round-trip loose and carried cartridges through world save/restore and test duplicate requests against objective cloning.
- [x] Verify every other custody state and attack/capture save boundary in a live continuation. *Reported passed by the user, 2026-09-30.*
  - *Source fix found afterwards (2026-09-30): accepted counter requests reloaded as ordinary orders, because `CounterOrder` was never saved. A sedative request accepted before a save therefore banked nothing when delivered, and Security could ask a second time.*
  - *Counter requests now record their step in `RequestContext`, and `world_state::restore_accepted_orders` re-attaches `CounterOrder`. This applies to the Spy's support request and the legacy counter track alike.*
  - *Saves from before the fix still reload those orders as ordinary ones.*

Exit: one full physical operation can be prevented, fought, won and lost with actual melee and useful chemistry. Capture is explicit and persistent; evidence UI or polished art is not carrying the experience.

### P2 — Spy investigation, assets and first playtest

Dependencies: P1.

- [x] Add one real evidence chain, one witness/support route and clear public progress text. Verify an innocent worker doing superficially similar work is not automatically implicated. *Done in `src/spy/case.rs`; automated-tested only.*
  - *The chain: Engineering's clamp report (witness) → cutting the clamp reads its pairing tag, which leads to the Cargo relay → seizing the relay reads its kit tag, which publicly names the operative.*
  - *Witnessing illicit work, or Security acting in person, also names them.*
  - *A name goes into `campaign.exposed` once, so the board shows "Persons of interest".*
  - *The board now shows a "Case file:" line (what is wrong, where, and one lead) from the replicated `SpyLead` on the locker. It uses only discovered facts, and a lead makes the notice public before the reveal tiers climb.*
  - *Test: an Engineering technician standing by the locker through the whole chain gets no intervention grounds and no board entry. `PROTOCOL_REVISION` is now 25.*
- [x] Remote-control support (rule 4G): a delivered Security request (e.g. a sedative) lets Security attempt the interception themselves, slower and less reliably than a player in person. Verify a solo player can win without leaving the lab, and that doing it in person is clearly better. *Built in `src/spy/support.rs`; playtest reported passed by the user, 2026-09-30.*
  - *Once the tampering is known (reported, found, or the operative exposed), a Security officer asks at the window for 5u of chloral hydrate. The request is exact; its text names the reagent and hints at the recipe ("reeks of chlorine") without giving it.*
  - *The delivery rides the ordinary `CounterOrder` → `CounterSupportApplied` path. It banks 2 doses once, and they are saved with the operation.*
  - *When the operative is exposed or the relay starts transmitting, "Officer Dunn" walks over from Security. Each 2 s attempt has a 60% chance to sedate. A downed operative is then secured, which counts as a win.*
  - *Automated tests cover the request gating, success, both misses spending the doses, and banking once. Whether it is balanced (slower and weaker than doing it in person) has not been played yet.*
- [x] Author and integrate original Spy assay locker, tamper clamp, field relay and loose/carried cartridge GLBs, with editable Blender source and export validation.
- [ ] Add/verify Spy animation and audio, two usable interception routes, cartridge/gadget/weapon carry/drop/throw presentation, both hands, and host/guest first-person alignment. Add alternate operations only after the first loop passes.
- [x] Replace old Spy-specific random sting/story/finale behavior atomically; preserve unrelated contraband, suspicion and resident systems. *Source pass 2026-09-30; not seen live with an old save.*
  - **New arcs:** no code path reaches the old Spy story any more. A new Spy arc is always `Module`, and it:
    - passes its own closing line to every `finish`;
    - airs no reveal lines;
    - gets no plot drift, legacy counter requests or "A Quiet Man" showdown.
  - **Old saves:** these were the gap. An unresolved chemist Spy or Blob arc saved under the old storyline loaded as `Legacy` and ran the old story in full. `CampaignRoster::adopt_replacements` (called from `shift::load_progress`) now hands such arcs to their replacement once:
    - lifecycle `Module`, plot 0, reveal `Hidden`, so a fresh investigation starts;
    - the Spy banks any old delivered department help as Security's sedative doses, once, and clears it so its own request slot is free;
    - the Blob clears that help, because it has no use for it.
  - **Untouched:** resolved arcs, history, Cult, AI and Changeling are not changed.
  - **No announcement:** the conversion is logged only, never aired. Announcing it would name a hidden antagonist.
  - **Board:** a module arc's notice no longer describes the old department countermeasure track.
  - **Old requests:** an old save's pending legacy counter requests reload as ordinary orders, so none can be misread as the new sedative.
  - **Old data kept:** the Spy's old prose and counter steps stay in `station.arc.ron`. Step 0 is the Spy support request's bookkeeping slot, and legacy-arc tests use the entry as a fixture.
  - **Sting unchanged:** the contraband sting is generic and was never Spy-specific (P0).
- [ ] Complete fresh solo, guest, late-join and save-continuation playtests. Apply the Spy cut/reduce criteria.

Exit: the player understands and can influence the theft without watching an idle NPC or consulting a wiki. This is the first decision point for continuing the expansion.

### P3 — chemical and melee object targets, then Blob topology

Dependencies: P2 accepted for normal selection and P0A combat contract. The user explicitly authorized the current Blob work in parallel as a debug-forced prototype; this does not waive P2 or Blob live acceptance.

- [x] Add a Blob object-dose path that checks the aimed target, reach and obstruction and consumes one real held-container application dose; ineffective treatment gives feedback.
- [ ] Generalize and stress-test mixed body/object chemical targeting, including a sustained maximum-front spray and proof against duplicated full doses.
- [x] Add opt-in Blob melee receivers through the shared validated actor/hand/range/obstruction/cooldown path, with no fake `Body` or Medical patient.
- [ ] Add explicit regression controls for ordinary fixtures, double-hit delivery and assault classification on object impacts.
- [x] Build and validate finite Blob topology with core, supply nodes, fronts, budding, suppression, branch disconnection and wall/ceiling mounts. Current authoring has 61 sites across four alternative trees; one core and its tree are selected per run. Map tests cover the authored positions and public-hallway gates.
- [x] Prove in topology tests that treatment opens a structural joint without severing it, an exposed melee strike accumulates rupture, a severed branch withers, and a chemically cleared interior surface leaf leaves its parent intact. Protected joints/core cannot be won by chemistry alone or unsuppressed blows.
- [x] Round-trip temporary suppression, partial rupture and the growth clock/cursor through RON; a failed opening window does not erase committed damage in the topology test.
- [ ] Verify permanent severing and downstream withering through an actual save continuation.
- [ ] Verify maximum-front exposure deduplication and first-person target bounds/occlusion against the rendered seam.
- [ ] Add known-hazard avoidance or restrict sites to proven nonessential routes; prove normal NPC work and player recovery remain possible.
- [ ] Profile the declared maximum greybox layout and co-op update traffic before increasing site count.

Exit: finite chemistry and actual melee interact predictably on a connected living front; suppressing then severing one important link removes a meaningful amount of threat without damage resets or duplicated effects.

### P4 — Blob encounter and art

Dependencies: P3.

- [x] Implement a debug-forced core encounter that teaches Space Cleaner and requires chemical exposure followed by validated melee rupture; topology tests cover chemistry-only and protected-melee failures.
- [ ] Demonstrate an alternate tactical approach and guarantee tool, initial counter stock and resupply when a vendor is unavailable.
- [x] Replace the timed department breach with gradual coverage and bounded station consequences. Reaching a department is not an immediate loss; there is no Blob-specific loss timer.
  - *Behind each department's door the Blob plants a foothold (a joint), then spreads two patches (surfaces) across the room.*
  - *Coverage is the share of a department's sites that have taken hold, from 0 to 1. The more covered, the worse:*
    - *work is slower (`DepartmentSupplies::pace_scale`, up to 4× at full coverage);*
    - *accidents are likelier (`risk_scale`, fed to `DepartmentProblemDirector`);*
    - *crew within 2.5 m of live growth may take toxin injuries that go to Medical like any other;*
    - *stability drains faster (one `StabilityEvent::DepartmentOverrun` (−3) per department-interval of full coverage).*
  - *Clearing patches gives ground back a piece at a time. Severing the foothold (chemistry then melee) withers the rest of the room.*
  - *The Blob can be in several departments at once, and ending the arc clears everything.*
  - *The Blob no longer causes a loss directly; station stability is the pressure.*
- [x] Multiple spawns and public-only maintenance access (user request, 2026-09-27).
  - *Map: the 8 department doors into maintenance are walled up, leaving 4 public entrances (both ends of the main corridor, and the south ends of both public side corridors).*
  - *The Blob graph is four trees (spawns A–D, one picked at random and saved in `BlobRun::core`). Every department is reached only after a public hallway, enforced by tests.*
  - *`tb_map::maintenance_opens_only_onto_public_hallways` replaces the old back-room-shortcut test.*
  - *Trails are drawn from each site's replicated parent (`BlobSite::parent`), and stair crossings are left unpainted. `PROTOCOL_REVISION` is now 26.*
  - *Not yet seen in game: rendered trails in the new corridors, whether overrun crew visibly stop working, and reachability of every site by a first-person player.*
- [ ] Prove retreat/replenishment, useful supply-node benefit, complete overrun recovery and fair timing in a live run.
- [x] Integrate original core, joint and surface GLBs with floor/wall/ceiling mounts, state indicators and restrained client-side budding, pulse, warning, contraction/recovery and withering animation.
- [x] Connect the front with pixel-painted infestation: four broad branching tissue variants and two irregular goo pools on floors, walls, ceilings and airlock thresholds. These are flat surface decals; the connection should read as infection covering the station. Correct the TrenchBroom-to-world conversion, surface normals and ceiling underside placement. *Co-op readability and growth timing still need live confirmation.*
- [ ] Restore surface-aligned painted growth across the maintenance stairs. The current position-based connection deliberately returns no route when two sites differ in floor height, leaving stair crossings unpainted; check all four real stair layouts before marking this complete. *Source pass (2026-09-30): a trail between decks walks to the nearest of the four maintenance stairs (within 30 m of flat travel) and paints every riser and tread; `lab::tb_map` checks each painted tread against the real step brush tops for all four flights. Only `a_tunnel` → `a_rim` (south stair) crosses decks in current content. Needs a live look (the `blob-stairs` review shot frames the north flight, not the south one this branch uses).*
- [x] Fade disconnected painted growth in place over eight seconds when its supplying core/branch is destroyed. A direct Spent transition also fades; Withering-to-Spent never resets opacity. Keep materials local to each colony. The user chose disappearing goo, so persistent dried painted residue is cut from this pass.
- [x] Make established colonies infect an area: stagger overlapping pools across the passage, add offshoots onto both lower-tunnel walls, and increase coverage after 30/75/150 seconds of living age. Save each site's age; replicate only its coarse spread tier (protocol revision 24), smoothing the visual expansion locally. Keep the authored graph for gameplay supply, not as a visible straight centreline.
- [x] Include the Spy/Blob GLBs and six Blob paint PNGs in release packaging, fail the packer when a named runtime export is missing, and classify authoring previews separately. Keep the Blob paint generator and its Cult canvas dependency available to a fresh checkout. *Local pack construction and missing-export checks passed; a frozen clean-checkout release build remains a separate gate.*
- [ ] Decide whether sound or additional state presentation improves readability after visual playtesting.
- [x] In chemist careers, give the Blob module sole ownership of its outcome so generic Siege, department victory and plot drift cannot finish it. The old authored Siege remains for legacy antagonist mode, outside this replacement scope.
- [ ] Playtest early containment, missed front, retreat/resupply, core rush, branch cut, overrun recovery and reload during regrowth. Chemistry-only core treatment and unsuppressed melee must fail to win; the combined sequence must succeed. Apply the Blob cut criteria.

Exit: the best choices involve fronts and supply connections, not clearing every individual patch. No progression-blocking navigation or growth/performance defects.

### P5 — AI control spike

Dependencies: P3 chemical/melee object seams, P0 lifecycle and P0A combat contract; recommended after P4 so only one new arc is being integrated at once.

- [x] Greybox two relays, a monitoring fixture, two physical hazards and a core in Engineering/maintenance using existing map markers and procedural shapes. This is a source/test milestone; visual placement and encounter timing still need live acceptance.
- [ ] Implement bounded perception/target commitment, capability removal, explicit override ownership and all release paths.
- [ ] Add scoped attack envelopes/occlusion with wall and inside/outside-footprint tests; preserve existing Cult hazard semantics. Verify chemical disruption pauses synchronization and exposes the command coupling for actual tool strikes, including after all defenses are removed.
- [ ] Add manual baseline bypasses for peripheral capabilities and one verified, replenishable chemical disruption for the core. Keep production equipment and a suitable tool available. The core requires disruption, accumulated melee damage, then deliberate isolation; a peripheral bypass or all-defenses-off state cannot waive either contribution.
- [x] Persist synchronization progress, temporary disruption, permanent coupling damage, relay cuts, attack phases and isolation independently. Failed windows retain damage; a broken coupling cannot restart synchronization. Source and RON round-trip checks pass; a real save continuation is still needed.
- [ ] Confirm isolation is not undone by routine Engineering work. Keep door closure out until dynamic route handling independently passes.

Exit: disabling different relays changes how the player fights, with learnable attack cues and no terminal-tour dependency.

### P6 — AI campaign and art

Dependencies: P5 accepted.

The user authorized the first AI asset pass on 2026-09-30. Its completed art
work is recorded below; the P5 live encounter gate continues separately.

- [ ] Add physical fault clues, concrete support, warned synchronization, the required disrupt/strike/isolate finale, failure recovery and bounded aftermath.
- [x] Integrate original device/core assets with idle/energized/disrupted/exposed/partial/broken/isolated presentation driven by public state. *2026-09-30: nine modular GLBs, editable source, moving handles/guards/links/louvers/monitor, and twelve inspected real-map state captures. See section 19. This checks the art integration, not guest or live encounter acceptance.*
- [ ] Validate production chemistry-only and physical-only failures against a successful combined finish, including defenses already disabled and reload after partial damage. *The existing control-model tests pass; fresh live continuation and guest evidence remain needed.*
- [ ] Replace old AI Siege/medicine victory and verify no permanent player occupancy or machine lock can remain.
- [ ] Playtest as a new player and with a late-joining guest. Apply the AI cut/reduce criteria before any extra sector or enemy.

Exit: the player can explain what the AI currently controls, remove a capability, and finish or recover from loss without a station simulation rewrite.

### Changeling greybox slice (2026-09-30)

*Built for a first playtest; debug-forced only (`REPLACEMENTS_IN_DEVELOPMENT`). Automated-tested; never played.*

- **Where it lives:** `src/changeling/` and `assets/data/station.changeling.ron`, plus four `changeling.*` markers in `lab.map` (Service, west maintenance hall, the Receiving dock, and the case beside it). None of the markers is within 6 m of another antagonist's site.
- **Opening:** the copying has already happened when the arc opens. The victim ("Deckhand Rook", synthetic) is down in the west maintenance hall with a scrap of pale skin beside them. Inspecting the scrap hints that cold stiffens the tissue.
- **The victim:** once treated, by the chemist or through Medical's ordinary casualty path, the victim names the courier, lingers 12 s and then leaves.
- **Cover and escape:** the impostor ("Courier Vance", a visitor cover, never a resident's name) waits at Service. It then makes for the dock and works the hatch for 120 s. That work pauses whenever it is down or away, and never resets. Finishing is the loss. Receiving radios that the hatch is cycling when the work begins.
- **Reveal:** confronting the courier with evidence (the victim's account or the scrap) makes it change. So does a chemist seeing it at the hatch. The change is a 1.5 s visible transformation before it can strike, never damage. Once changed, it gets a `CommittedStrike` (warning of at least 1 s) and `ExposedFleeing` grounds, and it runs for the dock.
- **Fairness:** before its reveal, a downed courier is an ordinary casualty. Its prompt and its reply never depend on what it is. Without evidence it just says it is waiting on a signature.
- **Required finish:** once the revealed organism is down, a separate tissue knot is exposed at its chest. It is an object receiver, with no `Body`, no Medical and no assault, handled like the Blob and AI receivers.
  - Chill it: anything whose effects include `Chilled` works, so ice or cryostylane, never one reagent name.
  - Tear it with three validated blows while it is stiff. Blows on live tissue glance off.
  - Seal it with the containment case in hand.
  - Rupture is durable. Left alone, the tissue knits the organism back up once after 25 s. Cold pauses that clock, and a torn knot never regenerates.
- **Guaranteed supply:** a containment case (a new pickable item, saved in the world snapshot) and a bottle of ice are set out once at `changeling.case`. More ice comes from the chamber's 273 K preset.
- **Saving and logging:** the private `ChangelingState` is saved in `progress.ron`, and world sync rebuilds the actors on load. `changelinglog.txt` records its state. Protocol revision 36.
- **Cut from this slice:**
  - copying a real resident, and the identity audit;
  - a DNA assay;
  - a Security or Medical support request (rule 4G);
  - the "one retry" escape rule (work just pauses);
  - art and audio (greybox primitives only);
  - overlap with other arcs (not in `OVERLAP_READY`).
- **Tests:** 18 in `changeling::tests`: every rule alone, the whole loop, the loss, the victim, the fairness controls, the regeneration limit, reload, and a whole-plugin schedule build.

**First playtest (`Chemist 1`, 2026-09-30): a loss the player never saw coming.**
- **What happened:** the player found the courier and inspected the scrap (t=95 s), then got on with lab work. The courier left Service at t=413 s with no cue at all. It started the hatch at t=453 s, which gave one radio line, and escaped at t=573 s.
- **The victim:** Rook stayed down the whole run. Medical had opened a case and put in a trauma order at the window, and a medic was seen walking over. It was the ordinary path, working: undelivered, the medicine never healed him, so the account naming the courier never came. The order didn't read as a Changeling lead.
- **Fixes (source pass, same day; not yet replayed):**
  - The Changeling posts a board notice with a "Case file" line (`ChangelingLead`, replicated on the scrap). It shows only discovered facts: the attack and the scrap, then the victim naming the courier, then the courier seen leaving, then the hatch, then the reveal.
  - A crew member who actually sees the courier leave its post reports it (`departure_seen`).
  - Receiving reports the hatch three times: when work starts, at halfway, and with 20 s left.
  - `changelinglog.txt` now records the victim's Medical status and damage, the sighting, and the hatch warnings.
  - Protocol revision 37.
- **Still to judge on the next run:** whether the 120 s hatch time is long enough once the warnings are audible.

**Second playtest (`Chemist 3`, 2026-10-02): the warnings worked, the fight did not read.**
- **What happened:**
  - The arc opened at t=546 s. Nobody radioed anything, and the board stayed empty because its first line needed the scrap inspected.
  - Rook never woke (105 damage throughout). Medical's Bicaridine request was delivered as an overdose, and the sign was down from t=788 s, so no retry reached the window.
  - The departure sighting (t=936 s) and Receiving's hatch reports (from t=976 s) both landed. The player reached the dock 31 s after the first hatch report and caught it there.
  - The player fought it for about 40 s and took three strikes. Between strikes it kept working the hatch, and it was never put down.
  - It escaped at t=1113 s. William: "I couldn't really tell what was going on."
- **Bugs found:**
  - A strike played the 0.5 s punch clip at the start of its 1.2 s warning, so the visible punch and the damage were 0.7 s apart.
  - After the reveal it barked errand lines. Every strike took its `Errand`, and re-sending the walk triggered `speech::notice_errands`.
  - It radioed spill complaints about the player's splashes.
  - "Courier Vance" collided with Dr. Vance on the radio.
  - The reveal narration was spoken by the courier.
  - The log wrote an EVENT every second and never recorded the creature's state.
- **William's calls:**
  - Patch this slice rather than rebuild it on the utility AI. The rebuild is drafted in `docs/changeling-npc-rebuild-plan.md` and deferred.
  - The victim is a real resident, and their department talks about them being missing.
  - It feeds once.
  - Security can finish it, but only on a roll of the dice.
- **Patch (same day; automated tests only, not yet replayed):**
  - **The victim is a real resident.** `take_victim` picks one from `victim_roles` by campaign id, saves the name, and leaves them collapsed at `changeling.victim`, never in front of a chemist.
    - From there it is the ordinary unwitnessed-casualty path: Medical answers only once someone finds and reports them.
    - Their department says they are missing at 60, 150 and 240 s, aloud and on its channel. The last line names the room they were last seen in.
    - Whoever reports them radios a hint about the scrap. Awake, the victim says the account aloud and on the radio.
    - A reload puts them back down with their saved damage. `admit_to_medical` is now the courier's only.
  - **Fight readability.**
    - `CommittedStrike` (shared with the Spy) cues a brace at commitment and the punch 0.3 s before impact.
    - `ChangelingForm.winding` rears the greybox arm up and back for the whole warning, and the arm darkens with damage (`tint_forms`).
    - Fighting it in reach (a chemist or a hunting officer) holds the hatch.
    - Hatch work shows a work gesture and cycling-door sounds every 1.6 s.
    - Lab narration covers the change, going down ("a knot of tissue keeps pulsing"), flagging at 50 damage, 8 s before it knits, and the knit itself. The courier never speaks it.
  - **Security (`changeling/support.rs`).** Once it is revealed and standing, up to two officers hunt it with `Pursuit::at`, and one farther off walks over. An officer standing over it while it is down rolls `success_chance` (0.4), at most `attempts` (2) times, 10 s apart. A success is `StoppedByDepartments`.
  - **Quieter courier.** It never barks or takes generic talk replies. Only crew with a department complain about spills.
  - **Rename.** The courier is now Courier Brandt.
  - **Log.** EVENT lines carry state only: the victim and their room, and the creature's state, damage and room. The clocks moved to SNAP lines.
  - Protocol revision 38.
- **Still to judge on the next run:**
  - whether the wind-up reads at fighting distance;
  - whether the missing-colleague lines lead anywhere before the courier leaves;
  - whether Security's two tries feel like a roll rather than a free win or a formality.

### P7 — Changeling identity spike

Dependencies: P2 evidence/custody lessons; recommended after accepted AI/Blob slices. This packet can fail without invalidating earlier antagonists.

- [ ] Implement one separate actor with two public appearance templates and stable private identity.
- [ ] Audit every name/face/conversation/order/report/social/custody surface and snapshot perceived identity for observations.
- [ ] Demonstrate ordinary resident continuity, independent inventories, truthful innocent controls and guest/save restoration.
- [ ] Apply the same ordinary sedative to an innocent worker and an unexposed impostor. Compare ordinary injury/collapse, Medical handling, melee/chemical consequences, reports and prompts; no hidden-species signal may appear before legitimate public exposure.
- [ ] Decide whether familiar-resident imitation is feasible. If not, test visitor-only presentation once; postpone the concept if that loses its appeal.

Exit: identity remains coherent across every tested surface. No fragile renaming workaround or secret truth sent to clients.

### P8 — Changeling reveal, containment and art

Dependencies: P7 accepted, P0A enemy/consequence contract and P3 chemical/melee object seams.

- [ ] Build one recoverable victim, clue, warned reveal, committed arm strike with actual recovery, optional single regeneration and explicit containment action. Preserve the one-second warning floor at maximum chemical tempo.
- [ ] Teach two viable approaches within the same required finish: chemically suppress revealed tissue, rupture it with actual melee, then contain. Ordinary humanoid incapacity is not victory. Use a separate tissue receiver, not repeated damage to a collapsed humanoid; prevent double hits on the receiver and parent.
- [ ] Guarantee a suitable tool and initial/replenishable suppressing chemistry. Persist partial rupture, temporary suppression and the finite recovery allowance independently; test failed windows, retreat, recovery already spent and load during containment. Removing regeneration after playtesting does not remove the required chemical opening.
- [ ] Author restrained revealed-form/accessory assets, readable suppressed/exposed/partial/ruptured tissue and case; preserve shared rig/status animation behavior and ordinary concealed injury. Add a biological assay only if needed after the physical loop works.
- [ ] Add warned escape preparation/travel/work with saved route, one retry, incapacitation/recovery interruption and mutually exclusive escaped/contained state; remove legacy generic finale/counter victory.
- [ ] Playtest innocence controls, missed evidence, impaired victim, early public exposure, regeneration and successful recovery/escape. Chemical-only and physical-only attempts cannot complete revealed containment; the combined sequence can, including when teammates divide the actions. Apply the Changeling rejection criteria.

Exit: identifying the threat and confronting it are both engaging. Otherwise leave this arc unshipped and record the failed premise; do not compensate with more powers.

### P9 — integrated release-readiness pass

Dependencies: each retained arc's acceptance gate. Do not wait for a rejected concept.

- [ ] Validate ordinary hidden selection, repeated arcs, new `CampaignId` boundaries, support carry rules and the one-active-arc invariant.
- [ ] Run supported old-save conversion fixtures and current private/public/wire round trips. Preserve resolved histories and Cult residue through all replacements.
- [ ] Complete shared combat and Cult regression checks, asset/release audits, appropriate full tests and actual solo/co-op sessions. Repeat the chemistry-only/physical-only negative cases and combined positive control for every retained tough finale; verify counter/tool access with an unavailable vendor or exhausted initial supply.
- [ ] Record per-arc shipped scope, omitted features, real performance measurements, player feedback and remaining issues. Enable normal selection only for accepted replacements.

Exit: an ordinary career can encounter the retained antagonists, win/lose them, save/rejoin and return to normal station work without collateral changes to Cult.

## 12. Acceptance and evidence matrix

The implementing agent owns automated checks and reproducible scenarios. A human playtest is required to establish engagement and first-time comprehension; staged captures and passing tests cannot prove fun. If that feedback is unavailable, mark the gate pending and keep the new content out of ordinary selection rather than claiming success.

| Area | Required negative case | Required positive control / expected result |
| --- | --- | --- |
| Physical actions | Actor interrupted, moved away, incapacitated, target removed or protected before commit | Uninterrupted reachable work completes once with correct custody/effect |
| Melee dispatch | Wrong hand/tool, cooldown, obstructed/out-of-range target, body plus child receiver, ordinary fixture | One valid shared-path strike affects one intended receiver; visible contact and authoritative bounds agree |
| Dosing | Empty/wrong/insufficient batch, stale request, through-wall target, duplicated request, overlapping bodies/props | Valid dose consumes exact emitted volume and affects eligible targets once; surplus remains |
| Required hybrid finales | Chemistry alone; unsuppressed melee alone; generic interaction after only one contribution; defenses already removed | Blob core, AI coupling and revealed Changeling tissue require the advertised chemical opening and actual physical damage, followed by their final action where applicable |
| Durable progress | Suppression expires, actor retreats, attack is interrupted, save reloads after partial rupture | Temporary effects expire under the declared clock; partial damage, severed links, broken coupling and spent recovery remain durable |
| Counter availability | Initial stock wasted, personal goodwill blocks a shop, usual vendor/victim unavailable, tool dropped | A reachable suitable tool and legitimate repeatable counter supply keep the required finish possible without duplication or a save reset |
| Attack readability | Maximum chemical tempo, late join, target changes after commitment, obstruction, chemically incapacitated attacker | New opted-in humanoid strikes preserve at least one simulation second of warning, validate the committed impact and expose real recovery; Cult timing is unchanged |
| Intervention grounds | Innocent/suspected target, concealed impostor, held weapon, occluded supposed witness, surrendered/secured target | Actual self-defense or verified public grounds permit the intended intervention; exposed flight need not have `Pursuit`; melee, harmful chemistry and casualty handling agree |
| Medical and custody | Collapse or Medical removal of pursuit is mistaken for capture; recovered captive resumes theft; core becomes a patient | Explicit secure/containment state survives treatment/reload; no remote extraction; innocent and concealed actors receive ordinary visible care; revealed tissue remains arc-owned |
| Object isolation | Striking/cooling a device triggers assault, Medical transport or humanoid collapse | Opt-in object reactions remain separate from humanoid social/medical systems and apply once |
| Evidence | Wrong sample, forged label, unrelated authentic report, innocent impaired resident | Correct provenance plus witnessed/contextual facts supports the advertised conclusion |
| Enemy budgets | Reload, interruption, alternate target and a second player try to refill/repeat an ability | Legitimate finite charge/recovery is available once and remains spent |
| Support | Completed/replayed old campaign order and support before its benefit can appear | Current unique support applies once or banks for a later relevant opportunity |
| Endings | Plot threshold, generic old finale or support delivery tries to end an unresolved physical operation | Actual validated objective outcome ends exactly once and releases owned state |
| Cleanup | Resolve/reload/replace while actor is holding loot, mid-attack or overriding a device | No orphan locks, active damage after outcome, duplicate items or deleted unrelated NPC work |
| Save/load | Every important transition and missing/changed marker | Correct stable identity/progress, safe attack restart, no free stock; a diagnostic safe fallback when content is invalid |
| Co-op | Simultaneous action, guest target/entity remapping, latency, disconnect with critical item, nearby innocent teammate | One shared result, coherent item recovery, host damage and correct late-join visuals; shared hybrid contributions work and Security attributes any offense to its actual actor |
| Hands and cues | Left request animates right, cosmetic stagger acts as stun, successful hit has miss feedback, collapse is masked | Correct first-/third-person hand and held prop, authoritative hit feedback, impairment/collapse precedence and honest reaction semantics |
| Navigation | Player collapse in approach, NPC with active route, closed door, wrong floor, crowded site | Valid replanning/retreat and at least one safe essential route; no wall phasing/teleport fix |
| Cult regression | Start/stop each new arc after a Cult victory with residue present | Cult ward/finale/support/conversion/guard behavior and persistent cleanup remain unchanged |
| Performance | Maximum active sites/effects and a guest joining mid-event | Measured frame/update/network costs within an agreed baseline budget; bounded growth and effects |

### Commands and checks

Re-read local build/test instructions. ChemGame is a binary target; do not use `--lib`. Example existing suites to run when affected:

```powershell
cargo test --bin chemgame arc::tests
cargo test --bin chemgame cult::
cargo test --bin chemgame showdown::
cargo test --bin chemgame combat::
cargo test --workspace
cargo clippy --workspace --all-targets
git diff --check
```

Add focused tests for each new module and shared delivery/identity changes. Cargo accepts one name filter per invocation. Run targeted checks during packets and the wider suite after integrated shared changes; repeat only for changed code or unresolved failures. Record existing warnings/failures separately. Use the repository's current asset classifier/Blender validator entry points after inspecting their help/docs; do not invent a command or rerun the destructive baseline generator.

### Live scenario checklist

For each retained arc record a fresh-start solo run, a prepared late-game run, a host/guest run, a guest joining after escalation, a save continuation, early prevention, a deliberate failed attempt, and a complete loss/recovery. Reuse scenarios where they cover several cases; do not run redundant full campaigns to check a single transition.

Include real first-person and guest views of both supported hands, off-hand chemical use, weapon/cartridge grip and drops, close-wall actions, slow/stimulant/pacified states and collapse. Verify new strike warnings at maximum tempo, committed footprints through real doorways, clear recovery and strikeable seams at normal reach. Exercise Spy interception/capture during Medical involvement and split chemical/melee duties between teammates in a tough finale. If an ability is unavailable in the current build, record that limitation rather than staging a false demonstration.

Observe whether a first-time tester can state what is happening, locate the next opportunity, name a counter, perform it and explain the result. Start with at least three first-time playthrough observations per accepted arc where practical; this is a small usability signal, not statistical proof. Log time to first useful decision, time spent waiting/travelling/re-clearing, retreats, mistaken accusations, unavoidable hits, intervention effect, chemistry accessibility and voluntarily attempted alternatives.

Suggested decision gate: testers can complete the taught path without developer commands, at least one alternate tactic demonstrably changes the encounter, and no repeated feedback identifies an unavoidable/unreadable step. A tester simply finishing is insufficient if they report only tedious maintenance. Iterate the decision/feedback that failed before adding more content.

For each required hybrid finish, ask whether chemistry creates a useful approach/attack opportunity and physical follow-through produces a satisfying, visible permanent change. Record failed windows and repeat preparation cost. If the loop feels like applying a key then waiting for a health bar, shorten the repeated work, improve the encounter decision or cut the concept; do not quietly remove the user's required chemistry-plus-melee finish. Different approaches can change route, support, tool or division of labor without becoming single-method victories.

Capture important states at normal camera distance and with ordinary lighting: unknown/early cue, attack warning, effective intervention, impaired enemy, defeat and inert aftermath. Test with sound off, color cues obscured and configurable bindings; core information must remain available. Use existing disposable capture/test-save guards and record whether any real career was touched.

The original design-only version of this plan did not include gameplay or visual validation. The implementation status and still-open live acceptance work are recorded below.

## 13. Optional Cult follow-up ideas — separate scope

The current Cult is the working reference and should remain intact. These are hypotheses to evaluate in its present build, not diagnosed defects or authorized changes:

1. **Intervention feedback:** after a ward/manifestation is treated, make sure the player notices the concrete world/progression consequence. Improve an unclear cue if testing finds one; do not replace the five-intervention gate or chemistry-sealed finale.
2. **Attack readability:** observe whether recent guard telegraphs and recovery windows are readable from the actual player camera and on a guest. Preserve the user's current combat tuning unless specific footage demonstrates a problem.
3. **Breathing room and resupply:** measure whether containment leaves enough time to prepare the next response. Adjust only if naturally timed play shows excessive stacking; staged tests do not establish this.
4. **Mid-finale continuity:** document the current reload/checkpoint behavior clearly. Consider a separate improvement if players find replaying a confrontation frustrating, without changing investigation progress or the win condition in this pass.
5. **Aftermath clarity:** verify inactive residue clearly reads as safe, optional cleanup and remains coherent during the next arc. The existing persistent cleanup feature is worth retaining.

Any selected Cult change should get its own bounded proposal/packet after the expansion work, with user review of the observed issue and preserved semantics. Do not make these five items prerequisites for the Spy prototype.

## 14. Copyable starting instruction for the implementing agent

> Read `docs/antagonist-expansion-plan.md` and current `AGENTS.md`. Implement P0, P0A, P1 and P2 as the first integrated delivery: a physically embodied Syndicate theft operation, meaningful evidence/support, shared melee interception and useful chemistry, explicit capture/Medical ownership, finite counterplay, original minimal assets, persistence and co-op validation. Re-read the current staged, unstaged and untracked melee/animation work and coordinate its owners; consume that combat system and add only the agreed missing contracts. Preserve the current Cult gameplay, assets and dirty concurrent edits. The ordinary Spy remains flexible, while later Blob-core, AI-coupling and revealed-Changeling finales require both chemistry and actual melee; do not substitute optional preparation or interaction-button damage for that requirement. Treat old non-Cult story/finale behavior as replaceable, but audit shared consumers before removal. Do not implement all four antagonists at once. Record actual automated and live evidence separately, and leave the first-time fun gate pending if no human has tested it. Use this plan's prototype/reduction gates before adding more content. Keep the final changes reviewable and update the implementation ledger with exactly what works, what was cut and what remains.

This suggested starting scope prevents an agent from attempting four unvalidated production campaigns in one pass. Later instructions can select the next packet explicitly.

## 15. Reference ledger

External references accessed 2026-09-26. Short summaries below are source-derived; the proposed objectives, numerical budgets, chemistry responses, assets and implementation choices in this plan are original adaptations.

- [Paradise Main Page](https://www.paradisestation.org/wiki/Main_Page): supplies the antagonist index requested by the user.
- [Paradise Traitor](https://www.paradisestation.org/wiki/index.php/Traitor): the relevant verified reference for a Syndicate spy is an ordinary crew member pursuing covert objectives with limited equipment and believable cover. A distinct current Paradise "Spy" rules page was not verified. Borrow goal-directed infiltration and finite tools; do not import its entire equipment catalogue.
- [Paradise Changeling](https://www.paradisestation.org/wiki/index.php/Changeling): DNA imitation, biological abilities and regenerative recovery inform the borrowed-identity/reveal concept. ChemGame's two-template limit, controlled evidence and single optional recovery are deliberate reductions; they are not a transcription of Paradise rules.
- [Paradise AI](https://www.paradisestation.org/wiki/AI): the AI's reach through cameras and electrical equipment, including doors/atmospheric controls and malfunction tools, suggests a threat whose capabilities depend on disruptable infrastructure. The malfunction reference redirects to this article. ChemGame's authored sector network is a proposed substitute for the much broader station simulation.
- [Paradise Blob](https://www.paradisestation.org/wiki/Blob): linked from the user's index, but repeated attempts did not retrieve the article during this research. Its current detailed rules were **not verified**. The connected-front, finite-site design here is a ChemGame proposal, not a claimed reproduction of that page. [Paradise's official code documentation](https://codedocs.paradisestation.org/) confirms Blob-related modules but was not treated as enough evidence for a detailed rules summary.

Local design/pipeline references: `docs/antagonist-system-review.md`, `docs/npc-thread-integration-plan.md`, `docs/utility-ai-plan.md`, `docs/cult-station-pass.md`, `docs/rogue-security-plan.md`, `docs/label-first-chemistry-plan.md`, `docs/chemical-character-animation-plan.md`, `assets/3dassets/station_starter_kit/README.md` and `release/assets.ron`. Older design text is background; current executable source and the user's latest scope decisions take precedence.

Melee integration inspection, 2026-09-26: active working-tree changes based on HEAD `d7545e4` in `src/combat/mod.rs`, `src/combat/melee.rs`, `src/combat/security.rs`, `src/player/mod.rs`, `src/player/viewmodel.rs`, `src/character_animation.rs`, `src/interaction/mod.rs`, `src/crew/mod.rs`, `src/utility_ai/medical.rs`, `src/body/mod.rs`, `src/containers/mod.rs`, `src/net/mod.rs` and `src/world_state.rs`, plus the current action-source/export changes. The index was empty when checked; these were unstaged/untracked changes and remain in flight. This is source inspection, not compilation, rendered validation or proof of gameplay quality. Rebaseline before implementation and follow current interfaces/protocols instead of pinning this plan's snapshot.

## 16. Historical Spy and Blob implementation handoff (2026-09-26)

This is the 2026-09-26 snapshot. Section 17 supersedes its selection, map, Blob pressure and acceptance claims. Preserve the Cult and shared melee work.

**Spy:** `src/spy/mod.rs` now dresses the physical assay locker, tamper device, field relay, loose cartridge and carried cartridge with original GLBs. These models provide distinct forms for the theft route, but the operative's social/evidence route, Security response, live equipment handling, and the reported too-fast first-time loss remain acceptance questions. Start from a fresh forced Spy save when retesting pacing.

**Blob:** `assets/data/station.blob.ron` and `assets/maps/lab.map` author twelve connected sites: core and supply in the lower maintenance tunnel, growth up the east stair, one ceiling and two wall sites in the perimeter hall, and two fronts at Bridge and Medical maintenance airlocks. `src/blob/mod.rs` asks the actual door state before allowing an interior bud; a conducting feeding node temporarily presses that door open. An interior surface starts the warned 180-second department overrun. The core remains below for a counterattack. The chemistry-then-validated-melee structural contract, bounded growth and persistence remain intact.

**Painted territory follow-up:** The visible footprint now uses staggered overlapping pools and offshoots across each route's surface, with additional lower-tunnel wall growth. Each living site's persisted `established_seconds` drives public spread tiers at 30, 75 and 150 seconds; an established core therefore gathers more surrounding goo over time. Once supply is destroyed, age stops and painted territory fades over eight seconds. Ceiling paint uses the visible casing underside (`lab::CEILING_PANEL_DROP`), not the roof slab hidden above it. This changes cosmetic coverage, not collision or the finite combat graph.

**Visuals and animation:** `assets/3dassets/build_antagonist_props.py` generates seven GLBs and an editable Blender source; `render_antagonist_props.py` produces an overall and Blob close preview. Blob meshes have modest asymmetry, shallow folds and bent tendrils within a minimal palette. `build_blob_trace.py` generates four branching tissue textures, two irregular goo-pool textures and their previews. Replicated site indices let every client dress the same authored traces along the lower floor, stair treads and risers, upper wall and ceiling, and airlock routes. The temporary purple state sphere was removed. Client-side visual children animate budding growth, asynchronous low-amplitude pulse, chemical contraction and recovery, withering, and a faster core double beat while the attack is warned; painted growth spreads with its child site and fades in place over eight seconds after losing its supply. Gameplay hit targets do not move. The four maintenance stairs now have continuous visible tread depth, and the two stair Blob markers sit above their tread tops. There are no authored skeletal or shape-key clips yet. Check the revised route and stair clearance in-game before adding richer deformation or sound.

**Evidence and next gate:** Blender reimport validated all seven GLBs. The latest debug build succeeded; all 12 focused Blob tests, three ceiling geometry tests and the four-stair geometry regression passed. Blob tests include real-map decal placement, saved establishment age and production-system fading through both direct Spent and Withering-to-Spent transitions. Eight real-map renders in `target/blob-review/territory/` show young versus established coverage, stairs, walls/ceiling, the Medical door and fading through a fully cleared surface. The asset packer built and verified all three content packs with the new exports and rejects a deliberately missing Blob GLB; the release-support tests passed. These captures stage age and death using the production presentation systems; they establish rendered asset loading and surface placement, not live encounter pacing, first-person targetability, co-op replication or fun. The latest pass was focused, not a new full-workspace test run or a frozen release build. Use `docs/antagonist-playtest-guide.md` and collect each run's logs before reusing a save. In particular, observe whether the lower-to-upper route is discoverable and the airlock breach is fair, whether the subtle motion reads at normal distance, and whether the Blob remains one strategic fight rather than repeated cleanup.

## 17. Next implementation packet and readiness review (2026-09-29)

**Decision:** Continue to a narrow Rogue AI control prototype (P5), then decide whether it earns P6 assets and campaign scope. The user has played Cult and Blob and completed a Blob branch/core fight. The Blob fight worked, but felt mostly like patch cleanup rather than a strong supply-cut decision; this is a focused follow-up, not a reason to halt all antagonist development. Do not add more Blob patches or declare its P3/P4 live and co-op gates complete from this report. Changeling remains conditional and comes after an AI decision.

**Current code, not the older handoff:** `arc::REPLACEMENTS_READY` and `RELEASE_ROSTER` already include Spy and Blob in ordinary chemist careers. Cult remains on its existing legacy path. AI and Changeling have legacy `station.arc.ron` definitions but no replacement plugin. The Blob now picks one of four saved cores and grows one of four authored trees (61 sites total), crosses a public hallway before entering a department, and applies gradual coverage pressure through department work, accidents, injuries and stability. Chemist Blob's module owns the outcome; the old Siege does not run beside it. `station.blob.ron` sets 60-second growth/budding, 18-second suppression and 8-second withering. Do not treat the old 180-second breach and twelve-site map descriptions above as current.

**Evidence boundary:** The user reports completing a branch/core fight. The preserved archive `target/antag-playtests/20260929-175939-blob-7d4e6b/` is a different run: its manifest says `Blob test 1`, its log says `Chemist 2`, and its 267-second trace has zero chemical and melee attempts. It demonstrates bounded early growth, not the reported fight. The collector now rejects a supplied slot that differs from the log header. Capture the next fight before another Blob launch if exact branch benefit or timing needs diagnosis. The current `cultlog.txt` was overwritten by a Blob run and only says Cult inactive; it is not evidence of the user's separate Cult playtest.

**P5 first slice for the implementing agent:**

1. Rebaseline the repository and choose one existing Engineering/maintenance location with verified player and NPC access. Keep AI replacement debug-forced (`ArcLifecycle::Module` for forced chemist AI only) until accepted; preserve Cult and the current Spy/Blob paths. Do not use the legacy Siege/cure definition as the new AI finale.
2. Greybox two reachable relays, one monitoring fixture, one warned floor discharge, one warned vent burst and one approachable core. Give each relay one clear capability. A manual bypass stops each peripheral hazard without chemistry; severing a relay durably removes its associated attack and releases its device override. Start with existing station shapes and cues; author the P6 GLBs only after the control choices prove interesting.
3. Make perception and attacks finite: observed target, committed marked footprint/cone, occlusion and evasion, recovery gap, no pursuit through a wall, no global doors or ChemMaster lockout. AI-owned leases must release on win, loss, save/load reconciliation, session exit and campaign replacement.
4. Require one replenishable chemical disruption of the core's energized coupling, validated melee damage that persists across missed windows and reload, then an explicit isolation action. Removing all relays must not bypass any finale contribution. Provide a basic tool and counter supply even when the vendor cannot help. Warn before synchronization can win; leave enough time for a measured solo preparation and travel route.
5. Prove two different approaches in the same greybox: disable the attack relay first, and rush the still-defended core. The player should be able to say what changed when a relay went down. Test chemistry-only, melee-only, all-relays-off, late join and cleanup controls before deciding whether the AI deserves P6.

**Blob follow-up alongside or after P5:** Restore pixel-painted connections over real stair treads/risers, because `blob::connection` currently drops edges with a floor-height change. In the next captured fight, measure how many active sites and department effects a joint/supply cut removes; make that consequence visible and useful before adjusting growth rate or adding content. Check tool/counter resupply, NPC exposure/navigation and co-op traffic before calling Blob accepted. Direct Blob action text now stays in the log without a radio/success chime; crew sightings and attack warnings retain their cues.

**Decision gate:** Proceed from P5 to P6 only if a first-time player can identify one controlled device, use a bypass or relay cut, perceive the lost AI capability, evade a warned attack and explain the disrupt/strike/isolate finish. If the prototype feels like a terminal tour or unavoidable hazard damage, reduce it to a local incident or cut it. Ordinary selection and final release acceptance for each arc remain separate from permission to prototype the next one.

**P5 implementation status (2026-09-29):** `src/rogue_ai/mod.rs` now owns a forced chemist-only replacement. It rebuilds a core, two cuttable relays and a tracking monitor from Engineering/maintenance map spots; procedural meshes are temporary. Each relay owns one warned attack: a committed floor footprint or fixed vent lane, with a recovery period and line-of-sight checks. The AI's save state records relay cuts, attack warnings, a 600-second synchronization clock, temporary water disruption, permanent wrench damage and final isolation separately. A fresh AI run places a wrench and filled water bottle by the approach. `rogueailog.txt` records actionable state and clocks. The underlying station doors, ChemMaster, Cult systems and ordinary AI selection are unchanged. Focused automated tests cover the control model and geometry, but a rendered/live run, save continuation, co-op late join and detailed warning-to-hit alignment are not yet accepted. P6 final assets and broader campaign fiction remain gated on that playtest.

**First AI solo log (Chemist 3):** The run reached `StoppedDirectly` at game time 164 seconds with stability 100. The vent relay was cut at 20.5 seconds and the floor relay at 53.5 seconds. Neither attack ever entered its warning phase, so this run does not validate the hazard or the tactical value of either cut. There were five ineffective strikes before the first effective water dose at 138 seconds. Three tool hits broke the coupling by 144.7 seconds; nine further strikes and two water attempts occurred before isolation at 164 seconds. `gamelog.txt` confirms the post-break feedback incorrectly said to disrupt the coupling again. Source now targets each hazard from its own local sensor rather than the core monitor's line of sight, gives an already-broken isolation instruction, preserves water after the break, and gives the broken core a distinct pale state and visible handle. Re-test the floor approach and defended core before checking P5's attack/choice gates. A win proves the sequence is completable, not that the encounter is yet engaging.

**World feedback pass (2026-09-29):** The user identified a cross-antagonist readability problem: the radio carries too much of the response to direct actions. Treat this as an acceptance gate for every antagonist. Radio is for remote reports, timed station-wide warnings and aftermath; the object or actor being touched must show its own state. Use a restrained material/shape/motion change at the affected location, an interaction label for precise confirmation, and sound only when it conveys a distinct event. A log line may remain for diagnosis, but a player standing at the target must be able to explain the result with the radio hidden. Do not cover the screen with repeated floating numbers, labels or success chimes.

- [x] AI greybox: replicate durable partial core damage and show three dark raised fractures as tool hits land; move the protective cover down during the water opening, make the broken shell pale, and move the core isolation handle through locked, ready and pulled positions. Both relay cabinets also have handles that drop when cut. The floor/vent warning marks remain at the committed impact location. The user reported this was visually better in play. The defended-core fight, attack cues and guest view still need separate acceptance.
- [ ] AI: show the live capability at each relay and an unmistakable local shutdown when its handle is pulled. Verify the player can distinguish an active floor sensor from an active vent sensor without reading radio, and see the warning at normal first-person distance from both approach routes. *Source pass (2026-09-30): each relay carries its capability on both faces in the warning marks' orange — a flat plate for the floor discharge, three louver slats for the vent. The mark glows while live, flares while its attack is in warning (replicated `AiDevice::charging`, protocol revision 33) and goes dark for good when the handle is pulled. No shutdown sound yet (no suitable asset). Needs a live look at distance.*
- [ ] AI as station equipment (2026-09-30, user direction): the core, monitor, and the terminals and vents it can seize are ordinary fixtures present in every career (`ai.core`, `ai.monitor`, `ai.supplies`, 7 `ai.terminal.*`, 10 `ai.vent.*` crisis spots across the station), idle with steel status marks. The AI no longer borrows Blob markers. When the arc runs it seizes 2 fixtures nearest the core (random among the 3 nearest), then one more per 90 s of synchronization up to 7, spreading from its live fixtures. Isolating a fixture never frees a slot. A seized terminal fires the floor discharge and a seized vent the lane burst from where it stands; one attack at a time station-wide. The monitor lists where live seized fixtures are. `AiProgress` replaced `relays`/`attacks` with `fixtures`; old saves load with none seized. Untested live: fixture placement was computed from the walkable volumes, not checked in the editor, and the spread rate is a starting guess.
- [x] Blob source pass: replicate saved partial rupture (current wire protocol revision 31), change the inspected site label, and show one or two restrained pixel-painted wound marks around the joint/core after effective melee hits. They persist when the chemical opening closes and fade with the site's death; no new 3D asset was introduced. Automated state/fade validation is separate from rendered and live visibility.
- [ ] Blob live pass: verify that chemical opening, regrowth and partial rupture look distinct at first-person distance; branch severing must visibly fade downstream paint and reclaim department space. Check whether a player chooses a supply cut from what the world shows instead of cleaning isolated patches by habit. Retain the minimalist pixel-painted goo and restrained tissue animation.
- [ ] Spy: tie the physical locker/clamp/relay/cartridge appearance and nearby crew behavior to tamper, theft, recovery and extraction states. The radio should report a distant discovery, while an investigator at the scene sees what changed and has a physical lead to pursue. Test with the radio hidden on a fresh Spy save, especially before the short-loss problem can recur.
  - *Audit pass (2026-10-02, automated only):*
    - *Officer Dunn no longer lingers after the arc ends; a new Spy arc starts with fresh fixtures.*
    - *The relay stops "transmitting" (and frees its pressure lease) whenever extraction is interrupted; a restart is heard and warned again.*
    - *Resuming a half-fitted clamp spends no second module. One `tampering_known()` gates Security's request, the locker pull and gossip.*
    - *Fallback lead: a clamp unreported for 40 s gets a routine check by the nearest Engineering resident, who walks over and reports only by the usual sight test (`case::run_panel_check`).*
    - *A Stranded carrier surrenders after 90 s (`stranded_surrender_seconds`, saved).*
    - *Security called by the whine alone walks to the relay and names the operative only on sight.*
    - *The cover varies per campaign (`operatives` pool, saved index; old saves keep Technician Hale), carries a resident-style name prompt, and device prompts no longer give orders. Exposure lines match what was witnessed.*
    - *Live check still needed: watch the panel-check walk, the surrender timer and the new labels on a fresh Spy save with the radio hidden.*
- [ ] Cult: audit the existing floor markings, conversion, pursuit and ritual cues with the same radio-hidden test. Keep the current Cult mechanics and art; add only a missing local cue revealed by observation.
- [ ] Run fresh solo and guest playtests with radio hidden for one encounter each. After an action, ask "what changed here, why, and what can you try next?" Record the answer alongside `*log.txt` and a short clip. Do not check an arc complete from automated state or radio text alone.

## 18. Stability-directed simultaneous antagonists (target, 2026-09-29)

> **Update 2026-10-30, the station director (plan `~/.claude/plans/i-want-to-do-dynamic-teacup.md`).** The band ceilings below stay as the *consequence* of falling stability: mistakes make the station harder until it recovers, and the director never eases off because of failure. What changed:
> - **Opening.** `director::opening` means no arc is rolled (`assign_campaign`), no minor visit happens (`threat::visits_held`), and no lab hazard fires until 12 min of open-lab station time **and** 4 deliveries, or 30 min regardless.
> - **Ceiling.** It is now `ceiling(band, CareerStage)`: Stable grows from 1 to 2 to 3 with career stage, and a worse band adds 1, 2 or 4 on top (capped at 5).
> - **Room from load, not from failure.** `load_drain`/`load_gap` thin routine resupply as live arcs rise (and quicken it with none). `shift::current_rules` clamps that relief so a struggling station is never calmer than a healthy one.
> - **Phases.** Stock pacing became the public `DirectorPhase` (Peak/Relax/Busy/Comfort/Routine).
>   - Relax only follows a peak that cost no stability, and it closes `PressureLeases` and arrivals to newcomers.
>   - Comfort on a Stable station raises accident risk ×1.5 and doubles minor-visit pace.
> - **Retired.** `EXTRA_ARC_GAP`, the hazard script's own `grace_seconds`, and the dead `scale_for_defeated`/`defeated_count` path.

**User decision:** In the finished chemist career, any of the five major antagonist types may coexist, with *more* simultaneous arcs permitted as station stability falls. This supersedes the earlier one-at-a-time design limit for this future phase. It does not authorize spawning unfinished AI/Changeling replacements in ordinary careers, altering Cult's current mechanics to fill slots, or immediately changing the existing single-arc selector. Ship the first overlapping pair only after both arcs can run independently through saves, outcomes and co-op.

**Evidence prompting the change:** The preserved `Chemist 5` Blob session is `target/antag-playtests/20260929-222442-blob-9e4ae1.zip`. It begins with a previously stopped Blob campaign #1, then the existing 180-second re-roll starts campaign #2 at game time 182.5. The second colony grew to eleven active/budding sites by t=782.6. Between t=824.7 and t=861.7 the player made eight effective chemical applications and fourteen effective melee hits, leaving three active sites; the core remained active at the last t=902.7 snapshot. `gamelog.txt` records stability reaching 100 by the intervention and remaining there, with ordinary deliveries and incidents continuing. This demonstrates a playable long encounter and sequential re-rolling, **not** simultaneous arcs or a stability-driven director. It also shows that a successful chemist may stay in the one-arc `Stable` tier for a long time; do not secretly add a second arc at 100 merely to showcase the feature.

**Director policy to prototype, not final tuning:** Count unresolved major arcs, one of each `AntagId`. Use the existing hysteretic `StabilityBand` on the host as the admission ceiling: `Stable` 1, `Strained` 2, `Unstable` 3, `Critical` 5, `Evacuating` 0 new arrivals. These are **ceilings, not quotas**. Opening a slot never teleports in an antagonist: require the lower band to persist for 60 simulation seconds, at least 120 seconds since the previous major arrival, and a 90-second quiet interval after a major arc resolves. Persist those clocks. At most one new arc arrives per admission window, beginning in its own discoverable preparation state. Do not admit while paused, evacuating, or displaying an unresolved ending report. If stability recovers, retain existing arcs and earned progress; simply stop admissions while unresolved count exceeds the new ceiling. The existing band recovery margins (75/80, 50/55, 25/30) prevent threshold jitter. Reassess timings with solo and guest playtests; never use current stability as permission to reset or erase an arc.

**Fun constraint:** The station already adds ordinary order load as stability worsens (`StabilityBand::active_order_bonus` reaches three). Five active narratives must not mean five simultaneous lethal clocks. A shared pressure budget should permit one immediate, high-attention attack/escape/countdown for solo play and at most two in co-op; other arcs continue investigation, travel, recovery and visible preparation. This budget schedules *pressure*, not arc existence, and may not silently freeze a player's lasting progress or let a villain complete an objective offscreen while deferred. Show the new arc first through a local world clue, with a later radio report if someone witnesses it. A player must be able to distinguish two concurrent problems and choose which to address without reading a hidden roster or handling duplicate generic crisis orders.

**Technical reality:** `arc::CampaignRoster` already serializes `active: Vec<CampaignArc>` and `max_active`, has `active_by_id`, and targeted counter orders carry `CampaignId`. However `Deref`/`DerefMut` still silently turn nearly every `Campaign` read/write into the *first* arc. `assign_campaign` and `reroll_campaign` create/replace one arc, `DriftClock` and `CounterSpawner` are global, `ending::FinishedArc`, `instability::ArcImpactTracker`, `shift::record_thwarting`, the standing board, and `arc::debug_log` inspect one arc. `CampaignSync` broadcasts the full roster, including hidden antagonist identity. Spy, Blob, Cult and AI own separate saved module resources already keyed or associated with a campaign, so one **of each type** is plausible; two copies of one type are not in scope. The AI greybox currently places cabinets on Blob-named maintenance markers, so an AI+Blob pair needs dedicated non-overlapping authored spots before it can be eligible. The graphify AST snapshot dated 2026-09-25 predates the latest work; source above is the authority.

Implementation packets for another agent, in order:

- [x] **M0 — Director contract, no gameplay change.** *Built 2026-09-30, not yet observed in a live run:* `src/arc/director.rs` has saved `Admission` state in `progress.ron`, pure `station_gate`/`candidate`/`ceiling`/`pressure_budget` checks and `rosterlog.txt` (VERDICT/EVENT/SNAP). `OVERLAP_READY` is Spy+Blob. Their authored map spots don't overlap; AI's do overlap Blob's, and a test records that. "Ending pending" is approximated as a resolved arc still holding its roster slot. The chemist count is logged raw, not smoothed. Nothing leases the pressure budget yet. Every antagonist/roster log header now carries `slot=` and `session=`, and the collector archives all same-slot, same-session logs together. The existing log lines already carried campaign IDs. Original packet text: Add an authority-only, saved admission state (next monotonic `CampaignId`, time in current band, next arrival/quiet clocks, recent antagonist history). Define pure eligibility tests for the ceiling, one-per-type, lifecycle readiness, map-site leases and pressure budget. Keep `max_active=1` and current selection until the next packet is integrated. Add `rosterlog.txt` event/snapshot data: stability value/band, ceiling, unresolved count and IDs, eligible/rejected candidates and reasons, admission clocks, outcomes and pressure leases; tag existing per-antagonist lines with campaign ID. Extend the collector to archive every active antagonist log from one session without overwriting or misidentifying another slot.
- [x] **M1 — Remove implicit primary-arc behavior.** *Built 2026-09-30, no gameplay change with one arc; not yet observed in a live run.*
  - **Shortcut removed:** `CampaignRoster` has no `Deref`. Callers use `arcs()`, `active_by_id`, `active_by_antag`, `module_arc` or `newest()`; `sole()` is test-only and asserts a single arc.
  - **Exact arcs:** `finish`/`nudge_plot` take a `CampaignArc`. The legacy plot, reveal and resolution loop per arc. The counter track and showdown pick the oldest eligible arc. Spy, Blob, AI and Cult act on their own arc by id.
  - **Unattributed plot sources:** illicit aid, ignored shenanigans and covert harm credit `aid_beneficiary` (the single live legacy arc) or nobody.
  - **Requests:** `order_intake::admit_for` ties arc-specific requests to their arc id.
  - **History and ids:** history is the roster's `completed: Vec<CompletedArc>`. `next_id` is never reused; old saves migrate arc-level history with ids 1..n.
  - **Protocol:** wire protocol revision 34.
  - **Still single-arc after M1:** re-roll still waits for every arc to resolve. The standing board and `<antag>log.txt` went per-arc in M2.
  - **Mutable borrows:** they mark the campaign changed and broadcast it, so systems read first and take `_mut` only to write.
  - Replace production `CampaignRoster` dereferences with explicit `active_by_id`, `active_by_antag`, or an iterator; remove `Deref`/`DerefMut` when migration compiles so a new caller cannot accidentally target slot zero. `ArcLifecycle`, plot/reveal, counter requests, support effects, physical object ownership and finish calls must operate on the exact arc ID. Successful generic illicit aid must be linked to one evidenced arc or remain neutral, never increase every hidden plot. Move history to a roster-level completed record; give each new arc a unique durable ID even when multiple finish in one frame. Keep old singular RON migration and current postcard wire round trips.
- [x] **M2 — Two-arc debug vertical slice.** *Built 2026-09-30; ticked by the user on 2026-09-30.*
  - **Starting the pair:** the debug antagonist test screen has "the Syndicate + the Blob". `CampaignChoice.with` asks `assign_campaign` for a second arc. `admit_pair` accepts it only when both antagonists are `REPLACEMENTS_READY` and `director::candidate` passes against both scripts' authored sites. It waits for those scripts to load. Otherwise the save stays single.
  - **Arcs and re-roll:** each arc gets its own id; `max_active` is 2. One arc ending leaves the other running, and nothing re-rolls until both have ended. The re-roll then starts a single arc and resets `max_active` to 1.
  - **Ending reports:** `ending::FinishedArc` queues loss reports oldest-first. One is on screen at a time; the next opens when it is dismissed, and none overwrites another. A crew-collapse evacuation is still final.
  - **Stability and thwart accounting:** the stability charge (`ArcImpactTracker`) and the thwart record were already per arc id. A test now covers two losses in one frame.
  - **Standing board:** `ui::board_notices` posts one notice per discovered arc, oldest first. A hidden arc posts nothing. The Spy lead goes on the Spy's notice only, and the Cult cleanup list appears once.
  - **Logs:** `arc::debug_log` keeps one open file per antagonist, so `spylog.txt` and `bloblog.txt` are written side by side.
  - **Tests:** 10 new tests: pair admission and refusals, one-ends-other-continues, RON and postcard round trips of the pair, the report queue, board notices, and stability charged once per arc.
  - **Live checks:** the packet asks for four: a real simultaneous run, a partial save/reload, a late-joining guest, and one arc ending while the other continues. The user ticked M2 without their results being written down here.
  - Original packet text: Admit only a debug-forced Spy+Blob pair after both standalone gates pass. Their saved private state, world entities, objective claims, interaction requests and cleanup stay keyed to their own campaign. Introduce a per-arc outcome report queue; ending UI may display one report at a time, never overwrite a second report, while only station stability reaching zero evacuates the career. Update station arc-impact and thwart/unlock accounting to process each resolution exactly once. Render separate discovered leads on the standing board without exposing an undiscovered actor or objective. Require a real simultaneous run, partial save/reload, a late-joining guest and one arc ending while the other continues.
- [ ] **M3 — Stability admission in ordinary chemist careers.** *Code built 2026-09-30; not yet observed in a live run.*
  - **Rule:** `director::decide` is the whole rule and is a pure function. `track_admission` acts on it (host only) and logs each `decision=` and action to `rosterlog.txt`.
  - **Who may arrive:** only `arc::admissible` antagonists, meaning rollable `REPLACEMENTS_READY` (Spy, Blob). They arrive beside any live arc, legacy Cult and AI included, under the band ceiling, after the 60 s settle and 120 s spacing, with no site conflict and one of each type. Only the newcomer has to be overlap-ready. This was changed after a 2026-09-30 playtest (`Chemist 9`): a re-rolled legacy AI blocked every arrival while stability fell to Unstable. The Cult+Spy, Cult+Blob and AI+Spy/Blob pairs have not had their spatial and crew review yet (M4).
  - **Freed slots:** a resolved arc beside a live one is retired after the 90 s quiet. The antagonist that just left cannot return through a freed slot for `SAME_TYPE_RETURN_SECONDS` (300). That is saved as `Admission.last_resolved`.
  - **Re-roll:** when every arc has ended, the re-roll still replaces the roster with one arc. It now skips the antagonists that just ended, unless nothing else is left.
  - **Recovery:** stability recovering never removes a live arc.
  - **Order pacing:** `Shift.concurrent_arcs` is mirrored on change. Each arc beyond the first multiplies the ordinary-order gap by 1 + `EXTRA_ARC_GAP` (0.25); superseded 2026-10-30 by `director::load_gap` (see the update at the top of §18). Spy work already scales with the chemist count. Protocol revision 35.
  - **Pressure budget:** `director::PressureLeases` allows one urgent phase at a time solo and two in co-op. Two phases count as urgent:
    - the Spy's relay transmitting (a 150 s countdown to a loss);
    - the Blob budding through a *department* door (60 s). The maintenance-to-hallway gate doesn't count.
  - **How it defers:** without room, the Spy waits at the relay holding the cartridge, which is still illicit, so a witness exposes them. The Blob keeps department doors shut and grows along the hallways instead. Nothing counts down while an arc is deferred, and each hold ends with its own countdown, so neither arc can starve the other.
  - **Holding and saving:** leases are host-only and not saved. Each module re-declares its hold every frame, which rebuilds them after a reload. `track_admission` drops the holds of resolved arcs, and `rosterlog.txt` shows the holders in `urgent=[…]` on each VERDICT line.
  - **Legacy arcs:** these hold a lease through the generic showdown (see M4). The Blob's core counterattack takes none, because it fires only when a chemist stands next to it.
  - **Tests:** 11 new tests:
    - holding near 100 stays single-arc; descent; recovery plus quiet plus no-same-type; oscillation; collapse;
    - which arcs can be joined; the live system admitting and pacing orders; the re-roll not repeating;
    - the lease budget; a solo Spy carrier waiting at the relay until the lease frees; only department-door budding counting as a Blob breach.
  - Original packet text: Enable the band ceilings and persisted pacing only for independently accepted replacements. A resolved arc frees its slot after the quiet interval; no duplicate active type, immediate same-type re-roll, or arrival into an occupied authored site. Rebalance normal orders and antagonist pressure against the actual count of chemists and active emergencies. Test band descent, recovery, oscillation, station collapse and a player keeping stability near 100 (which should remain single-arc). Keep antagonist-playable mode on its current singular path until separately designed.
- [ ] **M4 — Expand eligibility one arc at a time.** *Cult pass built 2026-09-30; not yet observed in a live run.*
  - **Cult port:** already done. Cult's module, allegiance ledger, aftermath, wards, counter track and showdown all act on its own arc id since M1. A Cult arriving mid-career starts its first-visit clock fresh, the same way a re-roll to Cult already works. No Cult treatment, pacing or art changed.
  - **Site conflicts are now positional:**
    - `director::Claims` holds real marker positions from `CrisisSpots`, not names. Names could never clash, because every antagonist uses its own prefix.
    - Two antagonists' sites closer than `CLAIM_METRES` (3 m) share a place.
    - The Blob offers one layout per spawn tree. A live Blob is judged by the tree it grew, and a new Blob spawns on a tree clear of the other live arcs (`blob::clear_cores`).
    - The Cult claims its encounter markers only (altar, guards, ward anchors), not the cosmetic `cult.scar.*` residue.
    - `track_admission` now waits for `MapReady`.
  - **Review results on the real map:**
    - **Cult + Spy:** no Spy marker within 6 m of any Cult marker.
    - **Cult + Blob:** tree A's doorway growth (`blob.a_gate`) is 2.4 m from `cult.altar`. Beside a Cult, the Blob grows B, C or D, and a Cult cannot join a Blob already on A.
    - **Spy + Blob (new finding):** `spy.tamper` is 1.3 m from `blob.b_bridge`. The old name check missed this, so the M2 pair could have grown tree B onto the Spy's clamp. Beside a Spy, the Blob now avoids tree B.
    - **Crew:** no overlap. Dunn and the operative are synthetic, never roster residents, so the Cult cannot convert them. Cult finale pursuers chase chemists only.
    - **AI (for its own review later):** the AI claims only its core, monitor and supplies. Its seizable terminals and vents sit 2–3 m from `spy.cache` and several Blob sites. Decide whether they count as claims before AI overlap.
  - **Showdown pressure lease:** the generic showdown (Cult's ritual finale, legacy Siege) now holds a `PressureLeases` hold. A showdown triggered only by the plot threshold waits for room. One the player starts at the Cult focus goes ahead at once, because the player chose that pressure.
  - **Debug pairs:** the antagonist test screen adds "the Cult + the Syndicate" and "the Cult + the Blob". `admit_pair` now follows the live rule: only the newcomer must be a ready replacement, so a legacy Cult may come first.
  - ~~**Still gated:** `OVERLAP_READY` does not include Cult, so the director never brings a Cult in as a second arc. Add it after the two Cult pairs are played.~~
  - **All five opened (2026-10-02, at the user's call; not yet observed in a live run):**
    - **Gates removed:** `OVERLAP_READY`, `REPLACEMENTS_IN_DEVELOPMENT`, `RELEASE_ROSTER` and `admissible` are gone. Every build rolls all five, and the director may bring in any type the roster lacks. AI and Changeling always run their own module; only the Cult is `Legacy`. The AI still waits for `AiReady`.
    - **Old saves:** an unresolved legacy AI arc is adopted by its module on load.
    - **Changeling claims:** it claims its `changeling.*` markers. On the real map none of them, nor `ai.core`, is within 8 m of another antagonist's site. A test seats all five at once when the Blob grows tree C or D.
    - **Crew review:** Changeling victims (Cargo, Engineering, Botany, Service) never include the Spy's Bridge mark. Spy and Changeling Security hunts both skip an officer who is already pursuing.
    - **Changeling pressure lease:** working the hatch (`Phase::Escaping`) now holds a lease. Without room, the courier keeps its cover at Service. Once found out, it runs regardless.
    - **Not settled:** whether the AI's seizable terminals and vents count as claims. They are treated as station equipment, so they don't.
  - **Tests:** 6 new or reworked:
    - positional candidates;
    - the real-map review, including the tree-B/clamp and tree-A/altar cases;
    - Blob spawn choice beside a Cult;
    - a legacy Cult taking a ready partner;
    - the showdown waiting for, or skipping, a lease.
  - Original packet text: Port Cult's legacy plot/counter/showdown and allegiance readers to explicit arc IDs without changing its current treatment, pacing or art; accept Cult overlap before adding it to the director. AI now uses dedicated `ai.*` markers (2026-09-30); pass its solo/control gates and review the fixtures it can seize, then accept AI overlap. Changeling is last, after its standalone implementation and playtest. Only then allow the full five-type `Critical` ceiling. Every added pair needs a spatial/crew/equipment conflict review and a real counterplay run; capability to deserialize five arcs alone is not acceptance.
- [ ] **M5 — Cross-arc stress and release gate.** Verify two arc outcomes in one frame, duplicate co-op requests, overlapping department requests, inventory/custody, world save continuation, guest late join, safe cleanup and five-arc performance. Measure first clue, time-to-response, number of simultaneous urgent tasks, avoidable losses, recoveries and whether testers can name what each arc is doing with radio hidden. Reduce the ceiling or pressure cadence if overlap becomes noise or a death spiral; the five-arc target is subordinate to a fair playable station.

The first concrete coding packet is **M0 plus the explicit-ID portion of M1**. Do not simply set `CampaignRoster.max_active` above one: with the current `Deref` behavior that would produce visible secondary entries whose systems still read and mutate only the primary arc.

## 19. Rogue AI equipment asset pass (2026-09-30)

- [x] Build nine original exports: command-core housing, discharge terminal,
  vent bypass, monitor mount/bar, shared isolation grip, sliding coupling
  guard, structural coupling link and vent shutter. `rogue_ai_props.blend`
  remains editable; the generator owns only this family. Blue-grey housings,
  ceramic insulation and small amber indicators keep the minimalist station
  style. No copied sprites, new character rig or added audio.
- [x] Integrate them into the current station-fixture implementation at
  `ai.core`, `ai.monitor`, `ai.terminal.*` and `ai.vent.*`. The current system
  uses its own map markers, rather than the earlier Blob greybox markers.
  `src/rogue_ai/presentation.rs` replaces the procedural cabinet blocks and
  reads the existing replicated `AiDevice`; it requires no wire schema change.
- [x] Animate local children: guards slide down during disruption; each
  effective structural hit tilts and drops a separate link; the handle moves
  through locked, ready and pulled poses; vent shutters open further during
  charging; the monitor bar slowly scans while controlled and stops on
  isolation. All powered indicators darken on isolation. Saved states dress
  directly in their correct pose. Shared materials and authoritative roots
  stay stable.
- [x] Deliver a catalog, placement/state ledger and repeatable build command
  in `assets/3dassets/rogue_ai_assets.md` and
  `tools/build-rogue-ai-assets.ps1`. The latter builds, validates and renders
  this family; `-WorldReview` adds a disposable capture using an isolated
  user-data directory and restores the caller's environment afterward.
- [x] Validate all nine GLBs through Blender reimport: opaque materials,
  embedded geometry, metre-scale bounds and no baked powered lamps. The
  core shell is 1,648 triangles; the terminal 820 and vent 576. The runtime
  model/pack contract and independent saved-state dressing tests pass, along
  with the fourteen AI control/map/save tests (sixteen focused tests total).
- [x] Build the debug game and inspect twelve production-rendered states in
  `target/rogue-ai-review/world/`: six core states, three terminal states, two
  vent states and the controlled monitor. Blender contact sheets are in
  `assets/3dassets/previews/rogue_ai/`. These staged captures prove loading,
  local state presentation and the reviewed Engineering placements; they
  do not establish a completed live fight or every station fixture's clearance.
- [x] Require all nine named exports in `release/assets.ron`; build and verify
  all three content packs locally. The existing preview-directory exclusion
  keeps the art references outside packs. A frozen release remains a separate
  gate.
- [ ] Playtest the finished equipment in a defended core fight and with a
  late-joining guest, including retreat, suppression expiry and partial damage
  save/reload. Verify local shutdown and strikeable links without the radio.
- [ ] Check every authored terminal/vent location and the vent warning from
  outside its lane. The existing attack footprint/volume presentation is
  retained; the close vent preview is inside that warning volume and cannot
  prove the lane boundary is clear from a safe approach. Add sound only if
  these live observations identify a missing cue.

This completes the first AI equipment art pass. The earlier P5 snapshot in
section 17 describes historical greybox hardware; use this section and the
current fixture source for new asset work.

### Mounting corrections (2026-09-30)

- [x] Move the core isolation channel and its grip onto an attached side panel,
  outside the descending guard's sweep. Locked, ready and pulled poses remain
  inside the channel on both approaches; the panel increases shell width to
  0.990 m without changing the interaction root.
- [x] Fit the vent grip to its existing slot: 70% scale, root Y=0.205 live and
  0.165 pulled. The entire moving grip clears the louvers and remains within
  the slot, rather than checking only its origin.
- [x] Mount both monitor lamps against the offset support post and narrow them
  to fit its width. Retain the existing state-driven lighting.
- [x] Regenerate the Blender source, nine exports and contact sheets through
  the existing build script. Add regression checks against the actual exported
  mesh bounds for both handle mounts, guard/louver clearance and lamp contact.
  All eighteen focused AI tests pass, including both new geometry regressions;
  the registered presentation system compiles with `DeviceVisualPart` visible
  to its parent module.
- [x] Build the debug game and generate twelve revised production captures in
  `target/rogue-ai-review/mounts-world/`. Inspect the broken core, isolated vent
  and active monitor in the real station, plus the Blender core-state sheet.
  The core handle remains beside the lowered guard; the pulled vent handle
  clears the grille; the monitor lamp sits against its support.
- [ ] Accept the revised hardware in a live defended fight and a guest session;
  these mounting corrections do not replace the open gameplay gates above.
