//! `cultlog.txt`: what the Cult is doing, written down as it happens.
//!
//! The sibling of `utility_ai::decision_log`'s `ailog.txt`, in the same shape:
//! one file per process, truncated at every launch, living next to `saves/`
//! rather than inside it, with the same `+elapsed` column so the two can be
//! read side by side. Authority-only; nothing here is replicated or read back.
//!
//! Two kinds of line:
//! - `EVENT` the moment something changes — a wave, an offer, a convert moving
//!   a rung, a rite, the showdown, the outcome.
//! - `CULT` every [`SNAPSHOT_SECONDS`]: the whole picture, plus how fast the
//!   plot has been climbing and a rough ETA to the showdown. That last is what
//!   answers "if nobody does anything, do they win, and when".

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use bevy::prelude::*;

use super::{CultProgress, RiteOpen, Script};
use crate::allegiance::{AllegianceLedger, Rung};
use crate::arc::{AntagId, Campaign, CampaignId};

const SNAPSHOT_SECONDS: f32 = 20.0;
/// How far back the plot rate is measured.
const RATE_WINDOW_SECONDS: f32 = 300.0;

pub(super) fn register(app: &mut App) {
    app.add_message::<crate::arc::discovery::ArcLogLine>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            open_log.run_if(crate::net::is_authority),
        )
        .add_systems(
            Update,
            log_cult
                // After the cult chain and its aftermath, so a line never lands a
                // frame before the thing it describes.
                .after(super::aftermath::AftermathUpdate)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

fn log_path() -> Option<PathBuf> {
    let dir = crate::saves::data_root();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        warn!("could not create {}: {error}", dir.display());
        return None;
    }
    Some(dir.join("cultlog.txt"))
}

fn shared_file() -> Option<Arc<Mutex<File>>> {
    static FILE: OnceLock<Option<Arc<Mutex<File>>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let path = log_path()?;
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .inspect_err(|error| eprintln!("could not open {}: {error}", path.display()))
            .ok()
            .map(|file| Arc::new(Mutex::new(file)))
    })
    .clone()
}

#[derive(Resource)]
struct CultLog {
    file: Arc<Mutex<File>>,
    started: Instant,
    snapshot_due: f32,
    /// `(game seconds, plot)`, oldest first, trimmed to the rate window.
    plot_history: Vec<(f32, i32)>,
    /// What the last frame looked like, so changes can be written as events.
    seen: Option<Seen>,
}

impl CultLog {
    fn write(&self, text: &str) {
        let stamp = format!("+{:>8.3}s", self.started.elapsed().as_secs_f64());
        let Ok(mut file) = self.file.lock() else {
            return;
        };
        // Best-effort: losing a diagnostic log is not worth crashing over.
        let _ = writeln!(file, "{stamp} {text}");
    }
}

fn open_log(mut commands: Commands, time: Res<Time>, slot: Option<Res<crate::saves::SaveSlot>>) {
    let Some(file) = shared_file() else {
        return;
    };
    let log = CultLog {
        file,
        started: Instant::now(),
        snapshot_due: time.elapsed_secs(),
        plot_history: Vec::new(),
        seen: None,
    };
    log.write(&crate::arc::log_header("Cult progress", slot.as_deref()));
    log.write(
        "EVENT = something changed this frame. CULT = periodic snapshot. \
         Times in snapshots are game seconds.",
    );
    log.write(
        "The Cult wins when plot reaches the showdown threshold and the finale's \
         deadline runs out (or every chemist is down). Plot drift only runs while \
         the shop is OPEN; a CLOSED shop also halves the wave clock and stops \
         Corwin's visits.",
    );
    log.write("");
    if let Some(path) = log_path() {
        info!("cult progress log: {}", path.display());
    }
    commands.insert_resource(log);
}

/// Everything worth comparing frame to frame.
#[derive(Clone, PartialEq)]
struct Seen {
    campaign: CampaignId,
    antag: AntagId,
    plot: i32,
    reveal: String,
    open: bool,
    stage: usize,
    offered: Option<usize>,
    resolved: usize,
    slots: usize,
    members: BTreeMap<String, Member>,
    rite: Option<usize>,
    unplaced: usize,
    visible: usize,
    exposed: Vec<String>,
    finale: bool,
    showdown: bool,
    outcome: Option<String>,
    /// Station stability band. An evacuation ends the save before the Cult
    /// can, so an AFK run needs to see it coming.
    band: Option<String>,
}

#[derive(Clone, PartialEq)]
struct Member {
    rung: Option<Rung>,
    broken: bool,
    exposed: bool,
    post: Option<usize>,
}

fn rung_label(rung: Option<Rung>) -> &'static str {
    match rung {
        None => "leaning",
        Some(Rung::Hidden) => "Sympathizer",
        Some(Rung::Open) => "Masked",
        Some(Rung::Bound) => "Blooded",
    }
}

#[allow(clippy::too_many_arguments)]
fn log_cult(
    time: Res<Time>,
    log: Option<ResMut<CultLog>>,
    campaign: Option<Res<Campaign>>,
    arc_script: Option<Res<crate::arc::Script>>,
    script: Option<Res<Script>>,
    progress: Res<CultProgress>,
    ledger: Option<Res<AllegianceLedger>>,
    rite: Option<Res<RiteOpen>>,
    showdown: Option<Res<crate::showdown::Showdown>>,
    shift: Option<Res<crate::orders::Shift>>,
    stability: Option<Res<crate::instability::Instability>>,
    mut notes: MessageReader<crate::arc::discovery::ArcLogLine>,
) {
    let (Some(mut log), Some(roster)) = (log, campaign) else {
        return;
    };
    // Sightings and witness visits (`arc::witness_visit`).
    for note in notes.read().filter(|note| note.antag == AntagId::Cult) {
        log.write(&note.line);
    }
    // The Cult's arc; failing that the newest, so the log can say what this
    // save drew instead.
    let Some(campaign) = roster
        .active_by_antag(AntagId::Cult)
        .or_else(|| roster.newest())
    else {
        return;
    };
    let now = time.elapsed_secs();
    let open = shift.as_ref().is_some_and(|shift| shift.accepting_orders);
    let members: BTreeMap<String, Member> = ledger
        .as_deref()
        .map(|ledger| {
            ledger
                .members
                .iter()
                .filter(|(_, entry)| entry.campaign == campaign.id)
                .map(|(name, entry)| {
                    (
                        name.clone(),
                        Member {
                            rung: entry.rung(),
                            broken: entry.broken,
                            exposed: entry.exposed,
                            post: entry.post,
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let seen = Seen {
        campaign: campaign.id,
        antag: campaign.antag,
        plot: campaign.plot,
        reveal: format!("{:?}", campaign.reveal),
        open,
        stage: progress.next_stage,
        offered: progress.offered_stage,
        resolved: campaign.resolved_objectives(),
        slots: campaign.objectives.len(),
        members,
        rite: rite.as_ref().map(|rite| rite.attendees.len()),
        unplaced: roster.cult_aftermath.unplaced(campaign.id).count(),
        visible: roster.cult_aftermath.pending(),
        exposed: campaign.exposed.clone(),
        finale: progress.finale_started,
        showdown: showdown.is_some(),
        outcome: campaign.outcome.map(|outcome| format!("{outcome:?}")),
        band: stability
            .as_ref()
            .map(|stability| format!("{:?}", stability.band)),
    };

    let before = log.seen.replace(seen.clone());
    for line in events(before.as_ref(), &seen, now) {
        log.write(&format!("EVENT {line}"));
    }

    log.plot_history.push((now, campaign.plot));
    log.plot_history
        .retain(|(at, _)| now - at <= RATE_WINDOW_SECONDS);

    if now < log.snapshot_due {
        return;
    }
    log.snapshot_due = now + SNAPSHOT_SECONDS;

    if campaign.antag != AntagId::Cult {
        log.write(&format!(
            "CULT inactive: this save drew {:?}. Nothing below applies until a Cult campaign is rolled.",
            campaign.antag
        ));
        return;
    }
    let showdown_at = arc_script.as_ref().map_or(75, |script| script.showdown_at);
    let stages = script.as_ref().map_or(0, |script| script.stages.len());

    let pace = log.plot_history.first().map(|(since, from)| {
        let minutes = ((now - since) / 60.0).max(1.0 / 60.0);
        (campaign.plot - from) as f32 / minutes
    });
    let eta = match (pace, campaign.outcome.is_some() || seen.showdown) {
        (_, true) => "-".to_string(),
        (Some(rate), false) if rate > 0.0 => {
            format!(
                "~{:.0} min",
                (showdown_at - campaign.plot).max(0) as f32 / rate
            )
        }
        _ => "never at this pace".to_string(),
    };

    let wave = if progress.next_stage >= stages {
        "all waves landed".to_string()
    } else if progress.wave_remaining <= 0.0 {
        format!("wave {}/{stages} not rolled yet", progress.next_stage + 1)
    } else {
        // A closed shop runs the wave clock at half speed.
        let real = if open {
            progress.wave_remaining
        } else {
            progress.wave_remaining / super::CLOSED_CLOCK_SCALE
        };
        format!("wave {}/{stages} in ~{real:.0}s", progress.next_stage + 1)
    };

    let converts: Vec<String> = ledger
        .as_deref()
        .map(|ledger| {
            ledger
                .members
                .iter()
                .filter(|(_, entry)| entry.campaign == campaign.id)
                .map(|(name, entry)| {
                    let mut tags = String::new();
                    if entry.broken {
                        tags.push_str(" FREED");
                    }
                    if entry.exposed {
                        tags.push_str(" exposed");
                    }
                    if let Some(post) = entry.post {
                        tags.push_str(&format!(" post#{post}"));
                    }
                    format!(
                        "{name}={} {:.2}{tags}",
                        rung_label(entry.rung()),
                        entry.devotion
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let converts = if converts.is_empty() {
        "none".to_string()
    } else {
        converts.join(", ")
    };

    let rite_status = match rite.as_deref() {
        Some(rite) => format!(
            "OPEN {:.0}s left, {} at pews",
            rite.remaining,
            rite.attendees.len()
        ),
        None if progress.rite_remaining > 0.0 => {
            format!("next in ~{:.0}s", progress.rite_remaining)
        }
        None => "waiting for a congregation of 2".to_string(),
    };
    let sacrament: u32 = progress.sacrament.iter().map(|(_, units)| *units).sum();

    let finale = match (showdown.as_deref(), campaign.outcome) {
        (_, Some(outcome)) => format!("OVER: {outcome:?}"),
        (Some(showdown), None) => {
            let (deadline, treated, needed) = showdown.status();
            format!("SHOWDOWN {deadline:.0}s left, sealed {treated:?}/{needed:?}")
        }
        (None, None) if progress.finale_started => "finale started".to_string(),
        (None, None) => format!(
            "no showdown yet (wards {}/{})",
            campaign.resolved_objectives(),
            super::FINALE_WARDS
        ),
    };

    log.write(&format!(
        "CULT t={now:.0}s | stability {} | plot {}/{showdown_at} ({:?}) pace {} eta {eta} | shop {} | {wave} | offer {} | objectives {}/{} | converts: {converts} | rite: {rite_status} | sacrament {sacrament}u | marks up {} / waiting {} | {finale}",
        stability.as_ref().map_or("?".to_string(), |stability| format!(
            "{:.0} {:?}",
            stability.value, stability.band
        )),
        campaign.plot,
        campaign.reveal,
        pace.map_or("?".to_string(), |rate| format!("{rate:+.1}/min")),
        if open { "OPEN" } else { "CLOSED" },
        progress
            .offered_stage
            .map_or("none".to_string(), |stage| format!("stage {} at the counter", stage + 1)),
        campaign.resolved_objectives(),
        campaign.objectives.len(),
        seen.visible,
        seen.unplaced,
    ));
}

/// What changed between two frames, as readable sentences.
fn events(before: Option<&Seen>, now: &Seen, t: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(before) = before else {
        lines.push(format!(
            "campaign #{} antag={:?} plot={} reveal={} at t={t:.0}s",
            now.campaign.0, now.antag, now.plot, now.reveal
        ));
        return lines;
    };
    if before.campaign != now.campaign || before.antag != now.antag {
        lines.push(format!(
            "new campaign #{} antag={:?}",
            now.campaign.0, now.antag
        ));
    }
    if now.antag != AntagId::Cult {
        return lines;
    }
    if before.plot != now.plot {
        lines.push(format!("plot {} -> {}", before.plot, now.plot));
    }
    if before.reveal != now.reveal {
        lines.push(format!("reveal {} -> {}", before.reveal, now.reveal));
    }
    if before.open != now.open {
        lines.push(format!(
            "shop {}",
            if now.open { "OPENED" } else { "CLOSED" }
        ));
    }
    if now.stage > before.stage {
        lines.push(format!("wave {} landed", now.stage));
    }
    if before.offered != now.offered {
        lines.push(match now.offered {
            Some(stage) => format!("Corwin offers stage {} at the counter", stage + 1),
            None => "Corwin's offer is gone (filled, declined or expired)".to_string(),
        });
    }
    if now.resolved != before.resolved || now.slots != before.slots {
        lines.push(format!(
            "objectives {}/{} -> {}/{}",
            before.resolved, before.slots, now.resolved, now.slots
        ));
    }
    for (name, member) in &now.members {
        let was = before.members.get(name);
        let was_rung = was.and_then(|was| was.rung);
        if member.broken && !was.is_some_and(|was| was.broken) {
            lines.push(format!("{name} FREED"));
        } else if was_rung != member.rung {
            lines.push(format!(
                "{name} {} -> {}",
                rung_label(was_rung),
                rung_label(member.rung)
            ));
        }
        if member.exposed && !was.is_some_and(|was| was.exposed) {
            lines.push(format!("{name} exposed"));
        }
        if member.post.is_some() && was.and_then(|was| was.post) != member.post {
            lines.push(format!(
                "{name} posted at objective #{}",
                member.post.unwrap_or_default()
            ));
        }
    }
    for name in before.members.keys() {
        if !now.members.contains_key(name) {
            lines.push(format!("{name} dropped from the ledger"));
        }
    }
    match (before.rite, now.rite) {
        (None, Some(_)) => lines.push("rite OPENED in the Chapel".to_string()),
        (Some(attended), None) => lines.push(format!(
            "rite CLOSED with {attended} attending (needs 2 to count)"
        )),
        (Some(a), Some(b)) if b > a => lines.push(format!("rite attendance {a} -> {b}")),
        _ => {}
    }
    if now.unplaced > before.unplaced {
        lines.push(format!(
            "{} marks waiting for a convert to put them up",
            now.unplaced
        ));
    }
    if now.visible != before.visible {
        lines.push(format!(
            "marks on the station {} -> {}",
            before.visible, now.visible
        ));
    }
    if now.finale && !before.finale {
        lines.push("finale started".to_string());
    }
    if now.showdown != before.showdown {
        lines.push(if now.showdown {
            "SHOWDOWN armed".to_string()
        } else {
            "showdown ended".to_string()
        });
    }
    if now.band != before.band {
        lines.push(format!(
            "stability band {} -> {}",
            before.band.as_deref().unwrap_or("?"),
            now.band.as_deref().unwrap_or("?")
        ));
    }
    if now.outcome != before.outcome {
        if let Some(outcome) = &now.outcome {
            lines.push(format!("OUTCOME {outcome}"));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> Seen {
        Seen {
            campaign: CampaignId(1),
            antag: AntagId::Cult,
            plot: 10,
            reveal: "Hidden".into(),
            open: false,
            stage: 0,
            offered: None,
            resolved: 0,
            slots: 0,
            members: BTreeMap::new(),
            rite: None,
            unplaced: 0,
            visible: 0,
            exposed: Vec::new(),
            finale: false,
            showdown: false,
            outcome: None,
            band: None,
        }
    }

    #[test]
    fn an_unchanged_frame_writes_nothing_and_changes_are_named() {
        let before = seen();
        assert!(events(Some(&before), &before, 0.0).is_empty());

        let mut after = seen();
        after.plot = 18;
        after.stage = 1;
        after.members.insert(
            "Chef Dubois".into(),
            Member {
                rung: Some(Rung::Hidden),
                broken: false,
                exposed: false,
                post: None,
            },
        );
        after.rite = Some(0);
        after.outcome = Some("PlotSucceeded".into());
        let lines = events(Some(&before), &after, 0.0);
        for expected in [
            "plot 10 -> 18",
            "wave 1 landed",
            "Chef Dubois leaning -> Sympathizer",
            "rite OPENED in the Chapel",
            "OUTCOME PlotSucceeded",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "missing '{expected}' in {lines:?}"
            );
        }
    }

    #[test]
    fn another_antagonists_save_only_reports_the_campaign() {
        let before = seen();
        let mut after = seen();
        after.antag = AntagId::Spy;
        after.plot = 50;
        assert_eq!(
            events(Some(&before), &after, 0.0),
            vec!["new campaign #1 antag=Spy".to_string()]
        );
    }
}
