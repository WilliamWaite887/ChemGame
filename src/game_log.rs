//! Plain-text general game log, for handing a whole session to someone (or an
//! AI) who was not there.
//!
//! `gamelog.txt` lives beside `saves/`, next to the specialist logs, and is
//! truncated at the start of every run. Where those each follow one system
//! closely (`ailog.txt` for crew decisions, `spylog.txt` / `bloblog.txt` /
//! `cultlog.txt` for antagonists), this one puts the whole station on one
//! timeline: everything said on the radio, everything crew say out loud,
//! every order and incident, every stability change, and a periodic snapshot
//! of the station.
//!
//! Authority-only and read-only: it never changes the game.

use std::fs::File;
use std::io::Write;
use std::time::Instant;

use bevy::prelude::*;

use crate::body::Body;
use crate::crew::CrewMember;
use crate::orders::{Department, OrderResolved};
use crate::player::Chemist;
use crate::radio::RadioLog;
use crate::speech::Speech;
use crate::utility_ai::{IncidentCreated, IncidentResolved};

/// Speech further than this from every chemist is not logged; it matches
/// `speech::EARSHOT`, beyond which the game does not show the line either.
const HEARD_METRES: f32 = 14.0;

/// How often the whole-station snapshot is written.
const SNAPSHOT_SECONDS: f32 = 30.0;

pub struct GameLogPlugin;

impl Plugin for GameLogPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GameLog>().add_systems(
            PostUpdate,
            (log_events, log_snapshot)
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

#[derive(Resource, Default)]
struct GameLog {
    file: Option<File>,
    tried: bool,
    started: Option<Instant>,
    radio_seen: Option<u64>,
    snapshot_due: f32,
    campaign: Option<String>,
    shop: Option<String>,
    chemists_down: Vec<Entity>,
}

impl GameLog {
    fn ensure_open(&mut self, slot: Option<&crate::saves::SaveSlot>) {
        if self.tried {
            return;
        }
        self.tried = true;
        self.file = open_truncated("gamelog.txt");
        self.started = Some(Instant::now());
        self.write(&format!(
            "=== ChemGame game log | slot={} ===",
            slot.map_or("unknown", crate::saves::SaveSlot::name)
        ));
        self.write("Each line: +wall-clock since launch, t=game seconds, then a tag.");
        self.write("RADIO = radio traffic; SAY = crew speech within earshot of a chemist; ORDER/INCIDENT/STABILITY/CAMPAIGN/SHOP/CHEMIST = events; SNAP = station state every 30s.");
        self.write("Detail logs beside this file: ailog.txt (crew decisions), spylog.txt, bloblog.txt, cultlog.txt.");
    }

    fn write(&mut self, line: &str) {
        if let Some(file) = &mut self.file {
            write_stamped(file, self.started, line);
        }
    }
}

/// Opens `name` beside `saves/`, emptied, for this process's log. Every
/// diagnostic log (this one, `ailog.txt`, the antagonist and roster logs)
/// opens through here, so they all land in one directory.
pub(crate) fn open_truncated(name: &str) -> Option<File> {
    let dir = crate::saves::data_root();
    let path = dir.join(name);
    let opened = std::fs::create_dir_all(&dir).and_then(|()| File::create(&path));
    match opened {
        Ok(file) => {
            info!("diagnostic log: {}", path.display());
            Some(file)
        }
        Err(error) => {
            warn!("could not open {}: {error}", path.display());
            None
        }
    }
}

/// Appends `line`, stamped with wall-clock seconds since `started`.
/// Best-effort: losing a diagnostic line is not worth crashing over.
pub(crate) fn write_stamped(file: &mut File, started: Option<Instant>, line: &str) {
    let stamp = started.map_or(0.0, |start| start.elapsed().as_secs_f64());
    let _ = writeln!(file, "+{stamp:>8.3}s {line}");
}

#[allow(clippy::too_many_arguments)]
fn log_events(
    time: Res<Time>,
    mut log: ResMut<GameLog>,
    slot: Option<Res<crate::saves::SaveSlot>>,
    radio: Option<Res<RadioLog>>,
    mut orders: MessageReader<OrderResolved>,
    mut created: MessageReader<IncidentCreated>,
    mut resolved: MessageReader<IncidentResolved>,
    mut stability: MessageReader<crate::instability::StabilityEvent>,
    campaign: Option<Res<crate::arc::Campaign>>,
    shift: Option<Res<crate::orders::Shift>>,
    names: Query<&CrewMember>,
    said: Query<(&CrewMember, &Speech, &Transform), Added<Speech>>,
    chemists: Query<(Entity, &Body, &Transform), With<Chemist>>,
) {
    log.ensure_open(slot.as_deref());
    let t = time.elapsed_secs();
    let name_of = |entity: Entity| {
        names
            .get(entity)
            .map_or_else(|_| format!("{entity:?}"), |member| member.name.clone())
    };

    if let Some(radio) = radio {
        let last = log.radio_seen;
        let fresh: Vec<String> = radio
            .entries
            .iter()
            .filter(|entry| last.is_none_or(|seen| entry.sequence > seen))
            .map(|entry| {
                format!(
                    "RADIO t={t:.0} [{:?}] {}{}",
                    entry.channel,
                    entry
                        .speaker
                        .as_deref()
                        .map_or(String::new(), |speaker| format!("{speaker}: ")),
                    entry.text
                )
            })
            .collect();
        if let Some(newest) = radio.entries.back() {
            log.radio_seen = Some(newest.sequence);
        }
        for line in fresh {
            log.write(&line);
        }
    }

    for (member, speech, at) in &said {
        // Only what a chemist could hear. Crew talk station-wide (every
        // errand gets a line), and the player never sees most of it.
        let heard = chemists
            .iter()
            .any(|(_, _, chemist)| chemist.translation.distance(at.translation) <= HEARD_METRES);
        if !heard {
            continue;
        }
        log.write(&format!(
            "SAY t={t:.0} {} ({}): \"{}\"",
            member.name, member.role, speech.text
        ));
    }

    for order in orders.read() {
        log.write(&format!(
            "ORDER t={t:.0} {} ({}) {:?} -> {:?} reagent={:?} quality={:?}",
            order.name, order.role, order.kind, order.outcome, order.reagent, order.quality
        ));
    }
    for incident in created.read() {
        log.write(&format!(
            "INCIDENT t={t:.0} #{} opened {:?} in {:?}: {} severity={:.2}",
            incident.id.0,
            incident.kind,
            incident.department,
            name_of(incident.subject),
            incident.severity.get()
        ));
    }
    for incident in resolved.read() {
        log.write(&format!("INCIDENT t={t:.0} #{} resolved", incident.id.0));
    }
    for event in stability.read() {
        log.write(&format!("STABILITY t={t:.0} {event:?}"));
    }

    if let Some(roster) = campaign {
        let summary = roster
            .arcs()
            .map(|campaign| {
                format!(
                    "#{} {:?} {:?} plot={} reveal={:?} exposed={} outcome={:?}",
                    campaign.id.0,
                    campaign.antag,
                    campaign.lifecycle,
                    campaign.plot,
                    campaign.reveal,
                    campaign.exposed.len(),
                    campaign.outcome
                )
            })
            .collect::<Vec<_>>()
            .join(" | ");
        if log.campaign.as_ref() != Some(&summary) {
            log.write(&format!("CAMPAIGN t={t:.0} {summary}"));
            log.campaign = Some(summary);
        }
    }
    if let Some(shift) = shift {
        let summary = format!(
            "shift {} sign={} called={}",
            shift.shift_number,
            if shift.accepting_orders {
                "OPEN"
            } else {
                "CLOSED"
            },
            shift.called
        );
        if log.shop.as_ref() != Some(&summary) {
            log.write(&format!("SHOP t={t:.0} {summary}"));
            log.shop = Some(summary);
        }
    }

    for (entity, body, _) in &chemists {
        let was_down = log.chemists_down.contains(&entity);
        if body.0.collapsed && !was_down {
            log.chemists_down.push(entity);
            log.write(&format!(
                "CHEMIST t={t:.0} {entity:?} collapsed, damage={:.0}",
                body.0.total().as_f32()
            ));
        } else if !body.0.collapsed && was_down {
            log.chemists_down.retain(|down| *down != entity);
            log.write(&format!("CHEMIST t={t:.0} {entity:?} back on their feet"));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn log_snapshot(
    time: Res<Time>,
    mut log: ResMut<GameLog>,
    shift: Option<Res<crate::orders::Shift>>,
    stability: Option<Res<crate::instability::Instability>>,
    supplies: Option<Res<crate::utility_ai::DepartmentSupplies>>,
    botany: Option<Res<crate::utility_ai::BotanyWorkState>>,
    incidents: Option<Res<crate::utility_ai::IncidentLedger>>,
    cases: Option<Res<crate::utility_ai::MedicalCaseLedger>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    crew: Query<&Body, (With<CrewMember>, Without<Chemist>)>,
    chemists: Query<(Entity, &Transform, &Body), With<Chemist>>,
) {
    let t = time.elapsed_secs();
    if t < log.snapshot_due {
        return;
    }
    log.snapshot_due = t + SNAPSHOT_SECONDS;

    let clock = shift.as_deref().map_or("shift ?".into(), |shift| {
        format!("shift {}", shift.shift_number)
    });
    let score = shift.as_deref().map_or("?".into(), |shift| {
        format!("delivered {} botched {}", shift.succeeded, shift.botched)
    });
    let stability = stability
        .as_deref()
        .map_or("?".into(), |s| format!("{:.0} {:?}", s.value, s.band));
    let crew_total = crew.iter().count();
    let crew_down = crew.iter().filter(|body| body.0.collapsed).count();
    let open_incidents = incidents
        .as_deref()
        .map_or(0, |ledger| ledger.active().count());
    let open_cases = cases.as_deref().map_or(0, |ledger| ledger.active().count());
    log.write(&format!(
        "SNAP t={t:.0} | {clock} | {score} | stability {stability} | crew {crew_total} ({crew_down} down) | incidents {open_incidents} | medical cases {open_cases}"
    ));

    let departments: Vec<String> = Department::ALL
        .into_iter()
        .map(|department| {
            let stock = supplies.as_deref().map_or("?".into(), |supplies| {
                format!(
                    "{:?} {:.2}",
                    supplies.reading(department),
                    supplies.level(department)
                )
            });
            let blob = supplies
                .as_deref()
                .map_or(0.0, |supplies| supplies.infestation(department));
            let standing = shift
                .as_deref()
                .map_or(0, |shift| shift.standing(department));
            let blob = if blob > 0.0 {
                format!(" blob {:.0}%", blob * 100.0)
            } else {
                String::new()
            };
            let shelves: String = botany
                .as_deref()
                .filter(|_| department == Department::Botany)
                .map(|botany| {
                    crate::utility_ai::SHELVES
                        .into_iter()
                        .map(|class| format!(" {class:?} {}", botany.treatments(class)))
                        .collect()
                })
                .unwrap_or_default();
            format!("{department:?}: stock {stock}{shelves} standing {standing}{blob}")
        })
        .collect();
    log.write(&format!("SNAP   departments | {}", departments.join(" | ")));

    for (entity, at, body) in &chemists {
        let room = areas
            .as_deref()
            .and_then(|areas| areas.room_at(at.translation))
            .unwrap_or("?");
        log.write(&format!(
            "SNAP   chemist {entity:?} in {room} damage {:.0}{}",
            body.0.total().as_f32(),
            if body.0.collapsed { " (down)" } else { "" }
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::{RadioChannel, RadioEntry};

    #[test]
    fn every_radio_line_is_written_exactly_once() {
        // Never the real gamelog.txt: a test must not touch the game's files.
        let path =
            std::env::temp_dir().join(format!("chemgame-gamelog-{}.txt", std::process::id()));
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<RadioLog>()
            .insert_resource(GameLog {
                file: Some(File::create(&path).unwrap()),
                tried: true,
                ..default()
            })
            .add_message::<OrderResolved>()
            .add_message::<IncidentCreated>()
            .add_message::<IncidentResolved>()
            .add_message::<crate::instability::StabilityEvent>()
            .add_systems(Update, log_events);

        let say = |app: &mut App, text: &str| {
            app.world_mut()
                .resource_mut::<RadioLog>()
                .push(RadioEntry::new(RadioChannel::Lab, text));
        };
        say(&mut app, "one");
        say(&mut app, "two");
        app.update();
        app.update();
        say(&mut app, "three");
        app.update();
        drop(app);

        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let radio: Vec<&str> = text.lines().filter(|line| line.contains("RADIO")).collect();
        assert_eq!(radio.len(), 3, "{text}");
        assert!(radio[2].ends_with("three"));
    }
}
