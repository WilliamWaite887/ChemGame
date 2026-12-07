# ChemGame

A first-person chemistry game built in Rust and Bevy. Players run a shared lab while the station's crew work, consume supplies, suffer injuries, and respond to threats. Chemistry connects production, medicine, hazards, investigations, and combat.

## Architecture at a glance

[main.rs](src/main.rs) composes Bevy plugins. **Entities and components** describe people, containers, and machines; **resources** hold shared databases, career state, and campaigns; **systems** update them through queries and typed messages. System sets, chains, and explicit constraints determine execution order.

```mermaid
flowchart LR
    Content["RON content + authored maps"] --> World["Station ECS state"]
    Input["Player input + UI"] -->|requests| Gameplay["Authoritative gameplay systems"]
    World --> Gameplay
    Gameplay <-->|chemistry calculations| Chemistry["chem_sim"]
    Gameplay -->|changes + messages| World
    World -->|replication + sync messages| Presentation["Presentation on each peer"]
    World -->|map, doors, smoke| Air["air + air_sim on each peer"]
    Air --> Presentation
    Air -->|authority applies exposure| Gameplay
    World -->|snapshots| Saves["Save slots"]
```

The host owns gameplay decisions; solo uses the same authority systems. Panels send requests for the authority to validate. Clients receive replicated components and resource snapshots (`*Sync` messages). Movement has local prediction; health and chemistry resolve on the authority.

## Module map

| Area | Main modules | Responsibility and connections |
| --- | --- | --- |
| Application and sessions | [main.rs](src/main.rs), `legal`, `menu`, `session`, `settings`, `tutorial` | Startup gates, save/session selection, training, pause, settings, and teardown. |
| Pure chemistry | [crates/chem_sim](crates/chem_sim/src/lib.rs) | Engine-free solutions, reagents, reactions, purity, pH, temperature, material effects, and metabolism. Depends on neither Bevy nor game modules. |
| Pure air simulation | [crates/air_sim](crates/air_sim/src/lib.rs) | Engine-free airflow and smoke concentration on connected deck grids. The game supplies geometry and sources. |
| Authored station | [lab](src/lab/mod.rs), `nav`, `door` | Maps supply geometry, collision/walkable volumes, navigation, machines, work points, and threat sites. |
| Input and player | [local_input](src/local_input/mod.rs), `player`, `interaction`, `spray` | Keyboard/controller actions, movement, targeting, interaction modes, machine access, and spray delivery. |
| Items and instruments | [containers](src/containers/mod.rs), `machines`, `produce`, `labels`, `inspection`, `analysis_reports` | Physical inventory, machine slots, processing, packaging, and analysis. Labels state claims; reports record measurements; solutions determine actual effects. |
| Chemistry in the world | [chem_data](src/chem_data/mod.rs), `chem_world`, `body`, `hazards`, `air` | Load `ChemDb`, resolve exposure and metabolism, and turn reaction effects into spills, fire, smoke, blasts, and equipment damage. |
| Crew and work | [crew](src/crew/mod.rs), `utility_ai`, `npc_motion`, `combat` | Crew identities, needs, jobs, reservations, travel/work, body spacing, pursuit, and intervention. |
| Requests and career | [order_intake](src/order_intake/mod.rs), `orders`, `shift` | Conversations and acceptance, delivery grading, remedies, deadlines, standing, pay, requisitions, restocking, and career pacing. |
| Research | [knowledge](src/knowledge/mod.rs), `textbook` | Discovery, research spending, and reference material. Chemistry works even before a recipe is learned. |
| Social and legal consequences | [social](src/social/mod.rs), `antagonist`, `addiction`, `estrangement`, `security`, `security_case`, `crisis` | Relationships, illicit trade, habits, suspicion, inspections, physical evidence/custody, appeals, and chemical emergencies. |
| Campaign control | [arc](src/arc/mod.rs), `arc::director`, `instability`, `threat`, `allegiance`, `showdown` | Campaign identities/outcomes, stability, admission and pacing, reusable scripted threads, hidden allegiance, and shared confrontations. |
| Major antagonists | [cult](src/cult/mod.rs), [spy](src/spy/mod.rs), [changeling](src/changeling/mod.rs), [rogue_ai](src/rogue_ai/mod.rs), [blob](src/blob/mod.rs) | Distinct operations built on shared chemistry, actors, navigation, jobs, and campaign contracts. |
| Department subplots | `rogue_security`, `bent_guard`, `obsessed`, `smuggler`, `saboteur`, `quack`, `botanist` | Recurring local requests, bargains, misconduct, and consequences alongside the major arcs. |
| Presentation and communication | [ui](src/ui/mod.rs), `speech`, `radio`, `audio`, `voice`, `fx`, `stagecraft`, `character_animation`, `freight` | HUD/panels, speech, delayed radio, sound/voice, animation, effects, and decorative conveyor parcels. |
| Networking | [net](src/net/mod.rs), `net::lobby`, `net::steam`, [patched transport](crates/bevy_replicon_renet2_patched/PATCH_NOTES.md) | Account binding, replication, resource sync, Steam lobbies, and Steam/direct transports. |
| Persistence and tooling | [saves](src/saves/mod.rs), `world_state`, `game_log`, `net::diagnostics`, `capture`, `character_lab`, `release_assets`, `asset_pack_format` | Save storage/restoration, diagnostics, developer fixtures, and packaged asset reading. Release tooling lives in `tools/` and `release/`. |

## How the systems connect

1. **Chemistry:** `machines` validates requests and changes a container's `Solution` using `chem_sim`. `ReactionsFired` feeds discovery and hazards. `hazards`, `chem_world`, and `air` carry released chemistry into the room; `body` applies exposure to players and NPCs.
2. **Station work:** `utility_ai` department adapters inspect supplies, equipment, patients, crops, and incidents, then publish `JobBoard` tickets. Selection reserves a target; `crew::Errand` provides travel; the department validates and applies completed work. Medical, Security, Engineering, Cargo, Service, Botany, and Bridge share this contract.
3. **Requests:** a private `PendingOrder` becomes an accepted `Order` with a deadline. Grading checks a reagent/category, chemical capability (`Remedy`), stock, or evidence bottle with its report. `OrderResolved` records grading; `FulfillmentApplied` separately records any subsequent transport/application result.
4. **Consequences:** results feed standing, pay, research, relationships, radio/speech, and stability. Threats react to these messages and physical events, reusing shared bodies, items, exposure, pursuit, and evidence.

`ControlOwner`/`LocomotionOwner` coordinate NPC handoffs between utility work, visits, errands, medical transport, pursuit, and remaining legacy ambient behavior. Clients receive public work/activity projections; scores, reservations, covert intent, and hidden allegiance stay authority-only.

## Game and world states

The world has **simultaneous state layers**: a lab can be open, strained, hosting multiple threats, and showing a player's machine panel at once.

### Application lifecycle

The top-level [AppState](src/main.rs) controls whether a playable world exists.

| State | Meaning |
| --- | --- |
| `Loading` | Load and validate the chemistry catalogs. |
| `Agreement` | Require the recorded EULA/privacy acceptance. |
| `PreRelease` | Show the notice when the pre-release gate is enabled. |
| `FirstRunTraining` | Route an eligible first launch into solo training; completion is optional. |
| `MainMenu` | Choose a save, training, or multiplayer session. |
| `Lobby` | Steam members, seats, and readiness; gameplay transport has not started. |
| `Connecting` | A guest completes transport and account handshakes before entering the lab. |
| `Playing` | The world and gameplay systems run. This includes training and career play. |

Startup applies the required gates before the launch destination. Solo/hosts launch into `Playing`; guests pass through `Connecting`, and Steam hosting normally uses `Lobby`. Leaving `Playing` flushes the save, closes transport, despawns session entities via `until_we_leave_the_lab()`, and resets resources.

### Independent gameplay state

| Layer | States or values | Effect |
| --- | --- | --- |
| Session kind | `Career`, `Training`, `Trailer` | Training reuses the simulation in a disposable solo session. Trailer is a developer recording session. Neither writes a career. |
| Launch mode | `Singleplayer`, `Host`, `Join`, `HostSteam`, `JoinSteam` | Select authority and transport. Direct `Host`/`Join` are development/test paths; the menu uses Steam for co-op. |
| Counter and shift | `Shift.accepting_orders`, `Shift.called` | New careers start closed. Closing stops ordinary arrivals; accepted deadlines, urgent support, and threats continue. Calling the shift shows a debrief while the station runs. |
| Career curriculum | `Fundamentals`, `Intermediate`, `Advanced`, `Expert`, `Mastery` | Research-book progression bands. Live order pressure also depends on station age, chemist count, stability, and concurrent arcs. |
| Department condition | `OnSchedule`, `Busy`, `Strained`, `Backlogged`, `Emergency` | Public summaries derived from work, incidents, and available workers. Separate from station-wide stability. |
| NPC execution | Visits: `Arriving`, `Waiting`, `Leaving`. Utility actions: `Selected`, `Reserving`, `Traveling`, `Performing`, `Resolving`. | Travel, work, interruption, and consequences have separate lifecycle steps. |
| Local interaction | Roaming, machine/book/crew panels, labelling, inspection, order/security conversations, AI console | Determines input, cursor, and machine claims for that player. It does not change `AppState`. |
| Pause | `Paused` plus `PauseScreen` | Stops local gameplay input. Solo also pauses virtual time; co-op keeps simulating for everyone. |
| Physical condition | Mixtures, temperature, injuries, bloodstream statuses, collapse/recovery, spills, smoke, fire, damaged fixtures | Coexisting entity/component state. Player collapse can lead to Medical recovery while the career continues. |

### Stability and campaign escalation

[instability](src/instability/mod.rs) owns station health, affected by orders, incidents, shortages, neglect, and time. Clients receive only its qualitative band. Recovery and deterioration thresholds differ to prevent flickering.

| Stability band | Admission ceiling for unresolved major arcs |
| --- | --- |
| `Stable` | 1 |
| `Strained` | 2 |
| `Unstable` | 3 |
| `Critical` | 5 |
| `Evacuating` | No new admissions; career ends. |

[arc::director](src/arc/director.rs) admits arcs within these ceilings after readiness, spacing, and quiet-period checks. Urgent phases share a budget of one in solo or two in co-op.

`Campaign` is a roster of arcs with stable `CampaignId`s and completed history. Each arc tracks its antagonist, objectives, reveal (`Hidden` → `Suspected` → `Named`), and optional outcome:

- `PlotSucceeded`: the antagonist completed its operation.
- `StoppedDirectly`: the player stopped it directly.
- `StoppedByDepartments`: department support stopped it.
- `StoppedUncaught`: the operation was blocked but the antagonist escaped unidentified.

Cult uses the `Legacy` plot/countermeasure/showdown lifecycle. Spy, Blob, AI, and Changeling use `Module` lifecycles, resolving physical operations through the shared campaign API.

| Major threat | Additional local state |
| --- | --- |
| Cult | Ritual progress, objectives, converts/allegiance, confrontations, and persistent station aftermath. |
| Spy | Cover, preparation/tampering, theft, objective custody, shipping, lying low, withdrawal, and resolution. |
| Changeling | `Arriving`, `Cover`, `Escaping`, `Contained`, `Escaped`; victim recovery and exposed tissue have separate state. |
| AI | `Drift`, `Rogue`, `Purge`, `Lockdown`; access, seized fixtures, attacks, and duct valves are tracked separately. |
| Blob | Sites can be `Dormant`, `Budding`, `Active`, `Suppressed`, `SuppressedBud`, `Recovering`, `Withering`, or `Spent`; connectivity determines their supply. |

**An arc ending does not end the career.** Wins continue through radio feedback; losses produce dismissible incident reports, and further arcs can arrive after cooldowns. Station stability reaching zero causes evacuation, persists `Shift.evacuated`, and makes that career unavailable to resume.

## Persistence and content boundaries

[saves](src/saves/mod.rs) stores named slots under ChemGame's user-data directory (`%LOCALAPPDATA%\ChemGame` on Windows), overridable with an absolute `CHEMGAME_DATA_ROOT`. Only the authority with a `SaveSlot` writes the career. Settings, account identity, legal acceptance, and onboarding belong to the profile outside individual slots.

| File | Owner and contents |
| --- | --- |
| `saves/<slot>/save.ron` | `knowledge`: notebook, known recipes, and research state. |
| `saves/<slot>/progress.ron` | `shift`: career totals, standing/pay, sign/debrief state, supplies, social state, stability, and campaign/threat progress. |
| `saves/<slot>/world.ron` | `world_state`: player/NPC physical state, inventories and mixtures, loose/slotted items, machines, accepted orders, appearances, and Security case state. |
| `saves/campaign.ron` | `saves`: cross-save record of thwarted antagonists. |

Save schemas persist selected fields; geometry and presentation are rebuilt. Accepted orders are restored; unaccepted requests are transient. Reagent keys remap mixtures across catalog reorderings. Slot files use signed, recoverable envelopes and backups.

`world_state` loads before default spawning and restores as players/fixtures become available. It captures in `PostUpdate`, autosaves changes every two seconds, and flushes on exit. Content resources survive menu transitions; session state is cleared.

Authoring lives in `assets/data/*.ron`, `assets/maps/`, and the model/texture/audio directories. The station is authored in TrenchBroom (`assets/maps/lab.map`). Shipping `packed-assets` builds use the authenticated pack reader and [release/assets.ron](release/assets.ron) manifest.

## Development and deeper references

Building needs Rust, a C/C++ toolchain, CMake for the Opus voice codec, and the Steamworks SDK configuration described in the [build/release guide](docs/steam-release.md). Steam need not be running for solo or direct development co-op.

```powershell
. .\tools\development-env.ps1
cargo run
cargo test --workspace
```

### Profiling

```powershell
cargo run --profile profiling --features tracy
```

Then connect the [Tracy](https://github.com/wolfpld/tracy/releases) viewer: every Bevy system is a zone in every frame. The viewer must be **v0.14.x**, matching the client this `Cargo.lock` pins (`tracy-client-sys` 0.29); a different version refuses to connect. The `profiling` profile builds the game at release's opt-level without release's LTO link, so game-code timings are representative and rebuilds stay incremental. Save a capture (`.tracy`) of a busy shift to compare runs; `tracy-csvexport` from the same release turns one into per-zone statistics.

- [Chemistry simulation](docs/chemistry-simulation.md): accounting, reactions, bodies, and world effects.
- [NPC and antagonist AI](docs/npc-ai.md): controllers, movement, perception, and consequences.
- [NPC work visibility](docs/npc-work-visibility.md): physical work and public presentation.
- [Tutorial design](docs/tutorial-design.md): training lifecycle and guidance.
- [Steam Cloud](docs/steam-cloud.md): platform paths and save synchronization.
- [Release workflow](docs/steam-release.md): snapshots, asset packs, builds, and validation.
