# Chemical character animation plan

Status: nine-family animation batch implemented, 2026-09-21. Thirty-six effect clips
are exported and connected to player, crew, and test-subject presentation.
The user liked the cold/paranoia pilot in-game. The subsequent families await their
in-game feedback; first-person sensory effects remain deferred.

## Delivery

- Standing/walking pairs for `Shiver`, `Suspicious`, `HotFoot`, `TrackingNothing`,
  `Giddy`, `Cough`, `Stimulated`, `Sedated`, and `Unsteady`/`WalkDrunk` in
  `assets/3dassets/glb/chem_effects.glb`; editable source and repeatable generator
  are separate from the canonical character mesh/rig source.
- Shared selection and name-based graph loading in `src/character_animation.rs`.
  The same manifest covers base clips, action clips, and the new effects.
- Mixture hysteresis, collapse/posture/action precedence, bounded playback rates,
  per-actor starting phases, and suppression of duplicate procedural jitter.
  Each pair has a mild performance and a strong performance. Mild gestures blend
  toward neutral in the asset generator while preserving the support-leg gait.
  Intensity enters strong at 1.2 and leaves below 0.85 (new effects start strong
  at 1.0), preventing flicker during metabolism. Strength crossfades preserve the
  current beat. Duration does not choose strength.
- Haste fidgets with impatient hands, sedation nods off then catches itself,
  and drunkenness reaches for balance. Walking preserves these performances;
  the drunken pair retains the existing authored stumble gait.
- Player observers use replicated displacement to identify movement, as crew
  observers already did. Presentation never moves the authoritative actor root.
- Debug isolated-state/intensity controls and an automated disposable capture
  route are documented in `docs/character-effect-testing.md`.
  In a debug solo/host session, Ctrl+F11 cycles neutral/cold/paranoia/mixed on
  both Analysis-room subjects, followed by burning, hallucination, euphoria,
  choking, haste, sedation, drunkenness, euphoria/hallucination, and burning/choking;
  Ctrl+F12 toggles intensity between 0.6 and 1.8;
  E resets a subject. The rack now includes a ninth, carbon-dioxide choking sample.
- Pilot validation: all 1,810 binary game tests and a development build passed.
  Batch-two validation: all 1,812 binary game tests and
  `cargo build --offline --bin chemgame` passed. Tests
  covered all six initial families, urgency precedence, loop endpoints, skeleton targets,
  isolated previews, and suppression of duplicate procedural motion.
- Polish validation: all 1,813 binary game tests passed, including all nine families,
  strength hysteresis and an actual playback-position check across strength changes.
  All 36 exported clips pass loop, finite-key, root-motion and skeleton checks.
  `cargo build --offline --bin chemgame` also passed; the development executable
  is ready for the user's playtest.
- Blender pose/motion previews were rendered and inspected. Loop endpoints,
  finite keys, clip names, and target paths across all character variants passed
  automated checks. Live renderer and multiplayer acceptance are tracked below.
  The user handles in-game testing and will report back; no game session was
  launched during these implementation passes.

## Direction

Make characters perform recognizable, goofy symptoms. A player across the room
should distinguish cold, panic, intoxication, drowsiness, and delight from the
silhouette and timing, even without particles or colour.

Use the existing character, rig, chemistry, and movement systems. Animation reads
body statuses, not reagent IDs: mixtures express their actual symptoms without
revealing an exact hidden ingredient. Exaggerate anticipation, delayed follow-through,
and failed attempts to regain composure. Leave quiet beats between the jokes.

## Baseline inspected before this pass

- `crates/chem_sim/src/effect.rs`: 23 body statuses with independent intensity
  and duration. These are sufficient inputs; this work needs no new status types.
- `src/character_lab/mod.rs::desired_character_animation`: sedation/sluggishness
  share `Sedated`; drunkenness/unsteadiness share `Unsteady`; haste/paranoia/euphoria
  share `Stimulated`. Other standing symptoms select `Idle`. Moving characters
  select `Walk` or `WalkDrunk`, after the collapse check.
- The inspected player and test GLBs each contain nine base clips: `Collapsed`,
  `Idle`, `Sedated`, `Sitting`, `Stimulated`, `Unsteady`, `Walk`, `WalkDrunk`, `Working`.
- `src/stagecraft.rs::character_clips` adds six shared action clips from
  `chem_actions.glb` for players and crew. The test mannequins still load only the
  nine base clips through a separate mapping.
- `src/player/mod.rs` and `src/crew/mod.rs` choose the active clip and cross-fade;
  action performances can override the status clip. NPC work/seat/lying poses
  also participate. This precedence needs an explicit shared policy.
- `src/fx/mod.rs::gait_offset` adds whole-model bobs, rolls, and shakes alongside
  tint and other effects. Distinct authored movement must replace the matching
  offsets where appropriate, or characters will receive the same reaction twice.
- The Analysis-room harness has stationary and walking subjects and eight real
  reagent samples. Some samples deliberately combine statuses, so isolated pose
  preview controls are also needed when comparing new animations.
- The local player's own body is normally hidden. This pass primarily improves
  NPCs and the appearance of other players; existing first-person symptom cues
  remain a separate presentation channel.

## First animation batch

Six performances, each with a standing loop and a moving counterpart: twelve new
clips. Start with cold and paranoia as the small end-to-end pilot, then finish the
other four using the same integration. Working names below are proposals.

| Status / clip family | Standing performance | Moving counterpart |
| --- | --- | --- |
| Chilled / Shiver | Cupped warming hands and tucked elbows, with shivering bursts and quiet pauses. | Preserved walking footwork under the same cold upper-body performance. |
| Paranoid / Suspicious | Freeze, check one shoulder, check the other much too quickly, slowly pretend everything is normal. | Guarded walk with alternating head checks and defensive elbows. |
| Burning / HotFoot | Alternate lifting each foot, fan the torso, frantic little brushing gesture. | High-kneed hurried steps and panicky forearms. |
| Hallucinating / TrackingNothing | Follow an imaginary object with the head, cautiously reach, recoil when it apparently moves. | Distracted head tracking and a restrained reaching arm over a continuous gait. |
| Euphoric / Giddy | Loose shoulders, buoyant knees, brief self-satisfied little shimmy. | Loose happy strut with exaggerated delayed arm swing. |
| Choking / Cough | Hunch, hand near the throat or mouth, two comic cough pulses, catch breath. | Shortened visual stride and upper-body cough pulses; movement remains gameplay-owned. |

All walk clips are in-place. Apparent hops, shuffles, and stride changes are visual
only. Match gait cadence to actual movement and keep feet near the floor; never
move the actor root to manufacture the performance.

## Remaining vocabulary

Every status gets an intentional presentation decision; some benefit from a small
gesture or surface cue instead of a continuous full-body loop.

| Status | Follow-up treatment |
| --- | --- |
| Hastened | Wind-up-toy readiness: raised heels, forward lean, rapid impatient hand movement; brisk matching gait. Keep it distinct from happy or suspicious. |
| Sedated | Head sinks, catches itself, sinks again; dangling wrists and heavy steps. Refine the existing family. |
| Sluggish | Arms feel comically heavy; slow recovery and dragging visual gait without the repeated sleepy head-drop. |
| Drunk | Preserve the existing stumbling walk; strengthen delayed head/hand follow-through and the almost-successful balance correction. |
| Unsteady | Tightrope arms and quick balance catches, more alert and abrupt than drunkenness. |
| Blurred | Lean in, squint, inspect a hand too close to the face, reposition it. Does not require new facial geometry initially. |
| Irradiated | Queasy hunch, occasional stomach clutch and small tremor. Supporting sickness cue rather than constant frantic motion. |
| Mutating | Inspect an offending hand, asymmetric shoulder hitch, then an alarmed look at the other hand. Coordinate with existing visual scaling. |
| Happiness | Milder buoyancy and open posture than euphoria; later reuse selected motions with restrained amplitude. |
| Sadness | Drooping shoulders, heavy arms, occasional exaggerated sigh. Distinguish from falling asleep. |
| Focused | Comically deliberate, steady head and careful hands; suppress competing small jitter. |
| Muted | Occasional attempt to speak followed by a puzzled touch near the mouth. No continuous mime routine. |
| Pacified | Relaxed shoulders and open hands. Preserve alertness and mobility. |
| Analgesic | Unusually relaxed posture; reduced pain flinch, not an apparent recovery from real damage. |
| Stabilized | Small settling/straightening gesture. Existing support cue can carry the sustained status. |
| RadiationShield | Keep the restrained surface cue; a full-body loop would communicate the wrong symptom. |
| Obscured | Keep the existing fade. Avoid conspicuous gestures or extra particles that defeat concealment. |

## Runtime design

1. **One shared resolver.** Move animation selection out of the debug-harness
   module into shared character presentation. Player, crew, and mannequins supply
   bloodstream, observed movement, posture, and current action to the same policy.
2. **A small clip library.** Follow `build_chemistry_actions.py`'s existing pattern:
   open `firstChar_rigged.blend`, author a separate effect-animation blend/GLB on
   that rig, and leave the canonical character source and department meshes intact.
   Verify skeleton paths and animation targets against every runtime variant.
3. **One clip manifest.** Resolve clips by authored names, with explicit missing
   clip diagnostics and a safe base fallback. Remove duplicated nine/fifteen-entry
   assumptions from loaders and tests. Adding an alphabetically earlier Action
   must not silently change which animation a status plays.
4. **One dominant performance.** Collapse/apparent death and required lying poses
   take precedence. Among eligible symptoms, choose by severity tier, then weighted
   intensity, with a stable tie-break. Start with breathing/fire distress ahead of
   mood gestures. Preserve the winner briefly and use a challenger margin to avoid
   flicker as metabolism changes intensities. Exact weights need preview tuning.
5. **Keep actions legible.** Existing pour/apply/attack performances temporarily
   own the gesture while the status state continues underneath. Return smoothly
   afterward. Collapse cancels incompatible performances. Never stand a seated
   actor up merely to play an idle symptom: use a compatible seated response or
   defer that full-body gesture while maintaining the visible secondary cue.
6. **Ship paired clips first.** Standing and moving variants give predictable
   silhouettes without introducing an entire additive animation system. Keep
   secondary procedural motion small and capped; suppress offsets already authored
   into the selected clip. Bone-masked overlays are a later option if action/status
   combinations justify their complexity.
7. **Intensity changes the performance.** Clamp playback-rate changes to plausible
   values. Blend expression strength against the appropriate neutral baseline,
   or author mild/strong variants where that blend harms foot placement. Duration
   alone must not make a doubled dose twice as frantic. Add quiet intervals and
   stable actor-specific phase offsets to avoid a synchronized room of mannequins.
8. **Local presentation from replicated state.** Reuse bloodstream and observed
   movement on every peer. Animation never writes authoritative positions,
   colliders, AI decisions, damage, or input. Do not promise identical frame phase
   across peers unless synchronization becomes an actual requirement.

## Later pass: first-person hallucination and paranoia

Explicitly deferred until after the character-animation pass. The affected player
should experience actual visual and audio effects, alongside the character
performance that other players observe.

- Hallucination: explore false sights and sounds, such as fleeting figures,
  imaginary movement, or sounds with no real source.
- Paranoia: explore perceived threats, such as peripheral movement and suspicious
  footsteps or whispers, with a distinct feel from general hallucination.
- These are candidate treatments, not a finalized effect list. Inspect existing
  first-person symptom and audio systems before choosing or adding effects.
- Derive the experience from the local player's actual statuses and intensity.
  Keep imagined sights and sounds local to that player; they must not create real
  actors, damage, AI alerts, or shared world events. Preserve player input.
- Validate onset, intensity, combinations, and complete cleanup when the status
  clears, along with comfort controls and multiplayer isolation in that later pass.

## Delivery and acceptance

- [x] Pilot: shared resolver/loading, Shiver + Suspicious standing/walking clips,
  and the real Analysis-room subjects using the production path.
- [x] Add debug-only isolated-status/intensity controls and a neutral comparison.
  Keep the existing injection/metabolism loop for end-to-end checks.
- [x] Complete HotFoot, TrackingNothing, Giddy, and Cough; extend real sample
  coverage for choking using current authored reagent data.
- [x] Refresh haste, sedation, and drunkenness; add paired mild/strong expression
  for all nine families. Preserve loop phase when strength changes.
- [x] Automated nine-family checks: status precedence, mixed-status stability, collapse/death,
  clearing/counteracting a status, movement/action/posture transitions, missing-clip
  fallback, and exported clip names/bone target compatibility. Use binary-target
  tests (for example `cargo test --bin chemgame character_lab`) and focused tests
  for the new shared module. No Bevy dependencies enter `chem_sim`.
- [ ] Visual checks: normal gameplay distance plus front/profile close-ups, mild
  and strong intensity, stationary and walking, held objects, seated/working NPCs,
  collapse/recovery, and mixtures. Review loop seams, floor contact, clipping,
  freeze frames, unintended jitter, and excessive motion.
- [ ] Readability check with tint/particles disabled: cold and paranoia must remain
  unmistakably different from each other and from the neutral/drunk controls.
- [ ] Multiplayer check: another player's body and crew show the correct symptom
  while moving; late observers recover the current sustained performance from
  replicated state. No root-position drift or interaction/reach changes.

Compilation and export inspection validate integration, not whether the animation
is funny or readable. Final sign-off requires rendered motion at game distance.
