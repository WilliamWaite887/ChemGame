# Utility AI audit — 2026-10-02

## Assessment

The existing utility AI is a useful foundation for continued antagonist development. Keep it and improve its shared contracts. A replacement selector, behavior tree, or general planning engine is not justified by the problems found here.

The strongest parts are physical world consequences, controller ownership, action-scoped reservations, department capabilities, and the separation of private decisions from public activity. The weakest parts are evidence correlation, investigation lifecycle, action revalidation, and distinguishing an executed animation/work interval from a successfully committed consequence.

For further antagonist development, the recommended order is: **trustworthy evidence → truthful action outcomes → bounded reconsideration → richer authored goals**.

## Implementation follow-up — 2026-10-02

The findings below preserve the original audit snapshot. The subsequent fix
wave implements findings 1–6 and refreshes the current architecture references:

- Witness interviews require memory about the investigation's own subject;
  unrelated handling cannot supply a suspect.
- The investigation limit applies to four concurrent canvasses, with separate
  bounded closed history and incident-level deduplication. Sequential cases
  continue to open without reopening retired incidents.
- Actor-attributed handling uses the actor's chemical concealment. Other
  stimulus kinds retain their subject visibility semantics, and the shared
  concealed sight-range helper is public.
- Food and glassware commits recheck condition, target, authorization, hand
  reach, sight, witnesses and supply. Prevented effects spend no stock;
  capacity-limited transfers retain the unused allotment.
- Active utility actors reconsider eligible jobs and opportunities on the
  staggered decision interval. Emergency offers can bypass the cadence;
  commitment, interruption policy and hysteresis still apply. Replacement
  claims are acquired before interruption, occupied alternatives are skipped,
  and delayed cleanup releases only the old action instance.
- `UtilityConsequenceResolved` reports `Applied`, `Partial` or a typed
  `Prevented` reason for the two reference covert adapters, correlated to the
  execution claim. A bounded acknowledgement ledger suppresses replay of
  recently resolved completions. Authority logs distinguish `EXEC` from
  `EFFECT`; other domain adapters retain their existing result contracts.

New regressions exercise unrelated evidence, sequential and bounded
investigations, concealed handling, real work followed by target movement or a
new observer, successful/partial effects, replayed completion, Important and
Emergency switching, claim contention and runtime hysteresis. The Saboteur
test that injects completion now places its actor within physical reach.

Provider rejection tracing and frame-time profiling from finding 7 remain
development work. No speculative provider scheduling/cache changes were made.
Live antagonist pacing, co-op presentation and save/reload acceptance remain
separate from the automated regression results. The ongoing Spy files were
left untouched.

Verification of the final source:

- `cargo test --workspace -- --test-threads=4`: **2,384 passed, 0 failed**, of
  which **2,178** are game tests. All **393 utility-AI tests** pass, including
  16 regressions added in this wave. Log:
  `target/utility-ai-fixes-workspace-final.log`.
- Targeted `rustfmt --check --edition 2021 --config skip_children=true` passes
  for the changed Rust files, and `git diff --check` passes.
- The three previously noted unrelated build warnings remain. No live or
  co-op playtest, reload acceptance or frame-time capture was performed.

## Scope and evidence

- Audited the current shared checkout at `dc17166`, including local changes where relevant. The checkout is active and dirty; this is a dated snapshot.
- The user is actively improving Spy integration. Its local changes are work in progress, not assessed as a finished implementation. No Spy or gameplay source was edited for this audit.
- Read the kernel, jobs, department activation, needs/social/food paths, perception, reports, investigations, covert actions, Cult actions, Medical, persistence/replication seams, and controller integration with crew/combat. Reviewed the other antagonist modules for architectural boundaries rather than auditing every campaign mechanic.
- Used the September 30 AST graph for orientation only. It predates the latest commit; findings below come from current source, not graph degree counts or inferred edges.
- Ran `. ./tools/development-env.ps1` followed by `cargo test --bin chemgame 'utility_ai::' -- --test-threads=4`: **377 passed, 0 failed, 1,785 filtered out**. Build completed in 35.14 seconds; tests in 0.28 seconds. Log: `target/utility-ai-audit-cargo.log`.
- The test build reports three warnings: `defeated_gap_scale` is unread, `DeliveryReceipt.id/request` are unread, and `scale_for_defeated` is unused. These are outside the utility kernel; the build is not warning-free.
- No live gameplay, performance capture, co-op session, or save/reload playtest was performed. The correctness findings are source-confirmed paths; this audit did not add their missing regression tests.

## What exists now

| Area | Current implementation | Development implication |
| --- | --- | --- |
| Selection | Normalized multiplicative scores, hard-zero gates, priority buckets, deterministic near-best variety | Adequate arbitration foundation; runtime reconsideration is narrower than the selector API suggests |
| Execution | Selected/reserving/traveling/performing/resolving phases, timeouts, ordinary errand navigation | Reuse this lifecycle; strengthen validation and consequence acknowledgement |
| Ownership | `ControlOwner`, `LocomotionOwner`, interruption helper, deferred cleanup, debug invariants | A strong existing seam for antagonist, order, pursuit, and Medical handoffs |
| Work | `JobBoard`, capabilities, cross-training, authored spots and capacities; adapters for all seven departments | Department work is already integrated; depth varies by department |
| Needs and social life | Hunger, fatigue, social pressure; real meals, rest, conversations, room appeal, chemistry-dependent capacity | Existing ordinary behavior can provide antagonist cover without another scheduler |
| Medical and aid | Real injuries, cases, transport, linked treatment requests, stock treatment, voluntary aid and custody | Preserve linked actor/patient/supply provenance instead of replacing it with abstract success |
| Knowledge | Geometric sight, hearing, chemical concealment, bounded decaying per-NPC memory | Good foundation, but event identity and actor visibility need strengthening |
| Reporting and investigation | Physical report actions, shared retelling gate, witness interviews and incident attribution | Main correctness risk for believable antagonist consequences |
| Covert behavior | Food poisoning and loose-container tampering through utility offers and physical chemical contents | Proven integration model; outcome and reach validation need refinement |
| Cult | Recruitment, rite attendance, vigil and defacement offers; allegiance-dependent priorities | Shows how campaign state can change resident choices through the existing seam |
| Other antagonist operations | Spy/Changeling operation phases and machine/site simulation for AI/Blob | Campaign sequencing can stay domain-specific; shared embodied actions should converge on common contracts |
| Diagnostics and tests | Decision/result/incident/station logs, real-plugin acceptance tests, contention tests at 30 and 64 actors | Strong functional coverage; not a performance or visual acceptance result |

Security's routine adapter currently staffs dispatch, a desk and evidence workstations. Its `security.patrol` capability is used for desk work; that name does not prove a moving patrol/search behavior. Interviews are substantive, but a general investigate/search/intervene chain is not supplied by the routine adapter (`security.rs:68`, `interviews.rs:244`).

## Findings requiring correctness work

### 1. P1 — An unrelated memory can become evidence against an innocent actor

**Source:** `src/utility_ai/interviews.rs:416-422`; attribution at `interviews.rs:447-460`.

For a poisoning linked to a tampered meal, testimony is restricted to that meal. For other investigations, the code tries the incident's own subject and then falls back to `memory.best(SuspiciousHandling, now)`. That fallback can supply a handling memory about an entirely different object. The recorded actor can become the case's suspect and then the incident's attributed source.

**Concrete trigger:** an NPC remembers innocent handling of beaker A, is interviewed about defacement or tampering of object B, and has no memory about B. The fallback supplies A's actor as testimony for B.

**Change:** require a matching subject/event link. If there is no relevant fact, record no useful testimony. Do not infer a culprit from an unrelated observation. Longer term, preserve event identity in addition to subject identity so repeat incidents on one object are distinguishable.

**Acceptance test:** two unrelated objects and actors; testimony about A must not identify anyone for B. A matching observation about B must still identify its actor.

### 2. P1 — Closed investigations permanently consume the four-case limit

**Source:** `src/utility_ai/interviews.rs:170-210`, `interviews.rs:273-284`, `interviews.rs:477-478`.

`InvestigationLedger::open` refuses new cases when `cases.len() >= 4`. Completed `Identified` and `Unsolved` cases remain in that vector. Only the entry-to-Playing reset clears it. Therefore four historical investigations can prevent further investigations during the same uninterrupted play session, even with no active canvasses.

**Change:** bound concurrent canvasses separately from bounded historical findings. Retain an incident-level investigated marker or archive so freeing a slot does not immediately reopen the same active incident. Ensure admission retries and diagnostics distinguish queue pressure from permanent refusal.

**Acceptance test:** close four cases, open a fifth distinct incident, and complete it. Also verify that retired cases do not re-open repeatedly and that four simultaneous active canvasses still enforce the intended bound.

### 3. P2 — Covert risk and witness sensing disagree about whose concealment applies

**Source:** `src/utility_ai/covert.rs:491-553`; `src/utility_ai/perception.rs:369-377`; emitted handling event at `covert.rs:847-851`.

`CovertSight::observed` uses the acting person's chemical concealment. `witness_stimuli` instead chooses `event.subject.or(event.actor)` before looking for a `Bloodstream`. A handling event usually has an object subject, such as a meal or beaker, which has no bloodstream. The actor's concealment is therefore ignored rather than used as a fallback.

**Concrete trigger:** a chemically concealed person handles an object. Their risk calculation discounts a distant observer, but the emitted object-subject event uses an unconcealed sight range and can identify the person.

There is also an intentional-looking strength difference: risk uses strength 1.0 while handling stimuli use 0.8. Decide that separately; fixing entity selection does not imply all perception strengths must be equal.

**Change:** separate visibility of an event/object from visibility and identification of its actor. At minimum, resolve the actor's concealment for actor-attributed handling rather than stopping at an object subject. Put the shared rules behind an API usable outside the private `covert` module.

**Acceptance test:** a real handling stimulus with an object subject and concealed actor, at a distance outside the actor's concealed range. Witness attribution must obey the agreed concealment rule; a close witness remains a positive control.

### 4. P2 — Covert consequence commits check sight but do not enforce physical reach

**Source:** `src/utility_ai/covert.rs:742-824`, `covert.rs:958-1041`; sight helper at `covert.rs:508-521`.

Food poisoning and container tampering reacquire the object and check sight/privacy when the work interval completes. Neither commit path checks interaction distance. The shared sight helper permits an unobstructed target up to the ordinary sight range, which is much greater than hand reach.

**Concrete trigger:** the actor or target moves apart after arrival while remaining visible in the same room. The remaining work interval can complete and apply chemicals remotely. Holding or storing glassware is protected by query exclusions, but that does not establish reach for all remaining loose targets.

**Change:** revalidate target existence, reach, obstruction, authorization and required world state at commitment. Where continued presence matters, validate during performance as well. Use target-appropriate reach rules that account for body spacing and shared workstations.

**Acceptance test:** move a loose target beyond handling reach but within sight after work begins. No chemical transfer or stock/allotment spend occurs. The equivalent nearby target still works.

## Framework development limits

### 5. Runtime selection does not reconsider an active action through the normal scorer

**Source:** `src/utility_ai/mod.rs:2113`, `mod.rs:2416-2422`, `mod.rs:1718-1771`.

The normal selector excludes actors with `CurrentAction` and invokes `select_candidate` with `current = None`. The hysteresis/current-selection machinery exists and is unit-tested, but it does not currently govern an active resident's choices. The separate preemption path considers only available Emergency `JobTicket`s. Important actions and even Emergency opportunities in `UtilityOpportunityBuffer` do not use that switching transaction.

This is a capability limit, not evidence that action commitment itself is wrong. Long travel is deliberately excluded from the action stopwatch and can make the delay substantial before an NPC considers a new report, campaign objective, or personal need.

**Recommendation:** extend the existing proposal/claim/commit transaction to the required job and opportunity classes. Re-evaluate on a bounded cadence or meaningful invalidation, apply minimum commitment and hysteresis, and acquire replacement claims before canceling the current action. Do not simply score every frame and interrupt whenever a score changes.

**Acceptance tests:** a newly available Important objective after commitment; an Emergency opportunity during routine work; a failed replacement claim preserving the old action; no flip-flopping between equally appealing targets.

### 6. Execution completion is not acknowledgement of a world consequence

**Source:** `src/utility_ai/mod.rs:2805-2813`, `mod.rs:2953-3007`; `src/utility_ai/covert.rs:765-809`; log at `decision_log.rs:305-329`.

The shared performer finishes an action as `Completed` when its timer expires. The kernel publishes that result and releases its execution state. A consequence adapter may subsequently reject the action because its target disappeared, a watcher arrived, authorization changed, or stock cannot transfer. The resolution log still says `Completed`.

This is a legitimate distinction between an attempted action and a committed effect, but the current event/log vocabulary loses it. A future goal planner must not advance an objective on the timer-completion message alone.

**Recommendation:** add explicit acknowledgement of the committed outcome, with reasons such as target gone, out of reach, watched, supply unavailable, or successfully applied. Either stage it before final resolution or retain separate execution and consequence events correlated by actor/action instance. Keep the existing ownership cleanup reliable.

**Acceptance test:** a watcher arriving during execution produces a prevented consequence and truthful diagnostics, while claims release once and no chemistry changes. A successful attempt reports an actual committed effect once.

### 7. Missing offers are hard to explain, and all providers rebuild every frame

**Source:** `src/utility_ai/mod.rs:1461-1498`, `mod.rs:2360-2422`; `reports.rs:99-188`; `covert.rs:579-697`; `decision_log.rs:236-303`.

Decision logs show candidates that reached the scorer. Providers often remove candidates before publishing them because of supply, knowledge, privacy or cooldown checks, and reservation filters remove more before scoring. Consequently, "why did the antagonist not act?" often has no explicit rejection reason in the score trace.

Decision clocks are staggered, but the per-frame opportunity buffer is cleared and rebuilt independently of those clocks. Reporting considers witness/listener pairs; covert checks repeatedly build geometry and scan observers. The existing 64-agent test explicitly tests contention correctness, not performance.

**Recommendation:** add bounded authority-only provider rejection/outcome tracing and measure provider time, candidate count, navigation requests and failure/retry rates. If profiling warrants it, index offers by actor and share immutable geometry/context for a frame; then cache or schedule expensive providers with explicit invalidation. Do not infer a present performance problem from loop structure alone.

## Architectural recommendations for antagonist integration

Keep three responsibilities explicit:

1. **Campaign/operation state:** what the antagonist wants and which steps are legal now. Persist this domain state and keep private truths authority-only.
2. **Utility proposals:** which legal action the embodied actor can attempt now, how valuable it is, what it knows, what it reserves, and when it can be interrupted.
3. **Execution/consequence:** travel, work, validation, physical effects and acknowledgement. Advance the operation only from the appropriate committed outcome.

The shared contract should cover actor identity, target identity, known target location, reservation/capability requirements, duration and commitment, interruptions, commit validation, public cues, and outcome correlation. This can be a small extension of `UtilityOpportunity` and the existing lifecycle. It does not require making every antagonist's phase machine part of the kernel.

For the ongoing Spy integration, use its operation state to publish eligible actions, retain the existing stable operative identity, and use the shared interruption/ownership helpers for resident participation. Reuse geometric observation and evidence correlation rules instead of duplicating a new version of witness truth. Treat these as integration guidance, not findings against unfinished Spy work.

AI/Blob site simulation should remain domain-specific. Utility AI is relevant when residents react to, repair, investigate, flee, or assist with those world facts; a stationary core or spreading site does not need an NPC needs scheduler.

Avoid adding a general multi-step planner until a representative actor must choose among several valid routes to one objective and a bounded domain phase machine no longer expresses that choice well. The immediate blockers found here are beneath that level.

## Persistence, presentation, and authoring

- `UtilityControlBundle` starts needs and memory from defaults (`mod.rs:385-395`). Needs, episodic witness memories and frame-level action state are not durably saved by the reviewed career persistence path. Custody, aid, supplies and allegiance do have dedicated durable contracts. Decide which *learned facts or concluded cases* must survive reload before building long investigations; do not save raw Entity handles or navigation state.
- Public activity/posture are replicated; private utility state has explicit replication tests. Preserve this boundary in new goals and traces. This audit does not certify every antagonist campaign/network field or guest presentation.
- Existing action cues, real chemical solutions and linked treatment recipients are assets to preserve. Timer completion, headless tests and visible animation remain different forms of evidence.
- `Sabotage` and `ConcealEvidence` appear in the action enum/presentation mapping, but this audit found no production utility providers implementing those generic actions. Do not count an enum arm as completed antagonist behavior.
- Needs/social tuning is authored and validated. Many covert/Cult weights and timing policies remain constants, and kernel duty/personal facts contain fixed values (`mod.rs:2275-2278`). Once new goals work reliably, expose the useful tuning knobs and connect actual actor/world pressure rather than adding more fixed scores.
- The kernel has about 3,000 lines before its tests and handles selection, handoffs, lifecycle, emergency transactions, fallback placement and presentation dispatch. Extract those responsibilities after their contracts are stable; splitting files by itself will not solve the correctness findings.

## Documentation drift

The master plan's opening still says five departments are complete and Security/Bridge/opportunities are next. Its later phase sections claim completion, while the progress ledger still labels Security, Bridge and antagonist actions "Not started" (`docs/utility-ai-plan.md:7`, `:3170-3173`). The source registers all seven adapters and the opportunity/covert/Cult providers.

`docs/npc-ai.md` still says `NotResident = Without<Ambient>` and that Service/Security/Bridge support crew remain on legacy ambient behavior. Current source uses `StationResident` for residency and includes those support rosters in their utility adapters. The opening also describes scoring every tick more broadly than the actual active-action rule.

Refresh the status/ownership reference before assigning the next development packets. Keep historical decisions, but label old checkpoints as history rather than allowing contradictory current-state claims.

## Suggested next packets and gates

| Order | Packet | Gate |
| --- | --- | --- |
| 1 | Evidence correctness and bounded investigation lifecycle | Unrelated observations cannot name a culprit; a fifth sequential case works; no historical case reopens indefinitely |
| 2 | Shared commit validation and acknowledged consequences | Reach/visibility/privacy/supply revalidated; one physical effect and one truthful outcome; claims release once |
| 3 | Bounded action reconsideration | Job and opportunity switching use transactional ownership; losing a claim preserves current work; commitment/hysteresis prevent thrashing |
| 4 | Current architecture reference and diagnostics | Each actor's owner, offered/rejected choices, execution failure and committed outcome can be explained from an authority trace |
| 5 | One representative integrated antagonist acceptance scenario | Ordinary cover → legal objective offer → physical action → player interruption or effect → correlated witness evidence → Security/Medical consequence |

Run focused new regressions and the real-plugin suite first. Then exercise the representative scenario on the authored map, with a reload and a co-op guest where the new state warrants it. Use frame-time measurements for scale claims and live observation for pacing/readability. The passing suite is a strong baseline; it does not close the specific missing cases above.
