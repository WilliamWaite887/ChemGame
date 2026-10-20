# NPC work visibility — October 17, 2026

Core and support crew in all seven departments use the same physical sequence:
claim a ticket, reach its target, face the work, perform, and commit the owning
department's consequence. Existing supply costs, priorities and work durations
remain the simulation inputs.

## Standby and public presentation

The kernel's `MaintainPost` fallback holds indefinitely after arrival, with no
minimum commitment. Finite `MaintainPost` opportunities, including the janitor's
inspection rounds, still complete normally. Travel retains its progress-based
stall recovery. Interrupted, incapacitated or reassigned workers release their
claims through the existing lifecycle.

Standby's reconsideration score is fixed at the existing fallback value; it
does not depend on retaining its first selection in the diagnostic history.
An absent history entry cannot turn standby into maximum-priority work.
Jobs claimed through reconsideration use the same existing supply and station
condition pacing as jobs selected during an available gap.

`At post` means the worker is holding standby; `Available` is a healthy gap under
utility control. Neither advertises an active assignment or work animation.
Every core/support resident has a distinct named standby post, with the generic
department fallback retained for other residents.
Support spawning uses that same named post as its initial route. Loading an
older ambient homecoming redirects its shared-home goal to the named post;
counter visits and travel elsewhere preserve their destination.

`PublicCrewStatus.work_animation` describes only visible work. Its four values
map to the existing Working, Charge, Apply and Pour clips. It is projected only
during valid performance and cleared on departure, withdrawal, or resolution.
Character animation reads this same public state on hosts and guests. Explicit
performances, motion, posture and incapacity retain their established priority.
Ordinary work no longer sends repeating stagecraft cues, and proximity to a post
does not imply working for utility-controlled or replicated residents.

Private action identities, scores, targets and motives remain authority-only.
Covert cover uses the corresponding honest public assignment and animation.
Serialized activity variants are appended; protocol revision is 58. No save
migration is needed because actions, reservations and work presentation are
reconstructed from station state.

## Approaches and evidence

Cargo uses its manifest board, weighing station, parcel shelf, dispatch panel
and requisitions desk. A narrow navigation approach between freight racks makes
the existing wall-mounted dispatch panel accessible without moving station
structure. Service uses the bar surface, serving hatch, crockery shelf and dining
tables. Medical bed approaches, Botany beds/nurseries/output desk, Security
stations and Bridge controls have explicit facing. Security checks kits at its
equipment locker. Supply assessments face the existing intake, equipment,
storage rack, workbench, dining table or research desk. Engineering's existing
equipment approaches remain the reference for validation.

Map tests bind markers to specific fixtures and check distance, facing,
walkability, route access and fixture clearance. Work completion rechecks
physical reach, the exact claim and the continued existence of a job's subject.
Invalid targets retire their obsolete tickets; recoverable travel failures and
interruptions reopen their claims. AI logs correlate CLAIM, ARRIVE, WORK, EXEC and EFFECT by actor
and action instance. EFFECT is emitted after a department commits its result;
standing watches acknowledge their cooldown transition. Standby emits no
repeated completion events.

## Verification

Automated coverage includes a 130-second stable standby, interruption by jobs,
needs and emergencies, target removal/displacement, all-department animation
projection, honest/covert equivalence, guest replication and a 300-second real
plugin scenario using the authored map, an injured patient and ingredients
grown by Botany during the scenario. Service must leave standby for that later
harvest; the test supplies no ready-made ingredients at startup.

The opt-in debug flag `--npc-work-playtest <output-directory>` captures standby
and active work in all seven departments twice, including a text record of the
public state beside each image. It also works with `--host` and `--join` when
both processes use the flag. Like the other debug playtests, it skips the
first-run legal/tutorial screens. Use separate isolated `CHEMGAME_DATA_ROOT`
paths with an empty `saves` directory to prevent legacy-save imports;
the review injects one real mild Medical injury and never supplies completed
actions. A work capture requires a real claimed department ticket and the
matching animation actually playing on the rig; covert cover is excluded from
these representative job samples. Captured frames establish appearance; automated phase/state checks
establish execution and replication. Two frames do not establish long-session
visual pacing.

`cargo test --workspace -- --test-threads=4` passes: 2,941 tests, zero failures,
three existing ignored tests. This includes 2,706 game tests, authored-map
clearance/navigation tests, the 130-second standby, the 300-second scenario,
late-join work animation and the existing save/load recovery checks.

The 300-second scenario committed real effects in all seven departments and
observed all four work animation categories. A separate 60 FPS navigation
regression walks to all four physical Botany output positions from both Service
workers' posts and the previously stalled approach, in both region orders.
The output approach now uses the clear aisle in front of the research desk.

The rendered solo walkthrough and a real localhost host/guest session each
captured standby plus all seven departments twice. Every capture checked the
rig's active clip against the public animation. All 16 host/guest capture pairs
match on worker, public status and rendered clip. Localhost networking needed
normal UDP access outside the execution sandbox. This verifies the local
host/guest path; it is not a two-machine Steam session.

Evidence is under `target/npc-job-investigation/`: `verified-solo/`,
`verified-host/`, `verified-guest/`, `verified-peer-comparison.json`,
`implementation-tests-r10.txt`, `final-build.txt`, and
`clippy-final-complete.txt`. Earlier failed experiments are retained separately.

Changed Rust files pass `rustfmt --check` and `git diff --check`.
The repository-wide formatting check still reports existing formatting drift
in untouched files; those files are preserved. `cargo build --bin chemgame`
and `cargo clippy --workspace --all-targets` both complete successfully.
Clippy still reports repository warnings.
