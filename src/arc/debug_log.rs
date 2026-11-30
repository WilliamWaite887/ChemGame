//! Comparable authority-only playtest logs for the four expansion antagonists.
//!
//! Cult keeps its established `cultlog.txt`. These files use the same EVENT /
//! periodic-snapshot shape and live beside `saves/`. A legacy arc is labeled
//! explicitly so its results cannot be mistaken for a replacement prototype.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::time::Instant;

use bevy::prelude::*;

use super::{AntagId, Campaign};

const SNAPSHOT_SECONDS: f32 = 20.0;

pub(super) fn register(app: &mut App) {
    app.init_resource::<AntagLog>()
        .add_message::<super::discovery::ArcLogLine>()
        .add_systems(
            PostUpdate,
            log_antag
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// Identifies this process's logs, so `tools/collect-antagonist-playtest.ps1`
/// can archive every log one session wrote without picking up a stale one
/// from an earlier run of the same save slot.
pub fn log_session() -> u64 {
    static SESSION: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SESSION.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    })
}

/// The first line of every antagonist/roster log. The collector parses the
/// `slot=` and `session=` fields.
pub fn header(what: &str, slot: Option<&crate::saves::SaveSlot>) -> String {
    format!(
        "=== ChemGame {what} playtest log | slot={} | session={} ===",
        slot.map_or("unknown", crate::saves::SaveSlot::name),
        log_session()
    )
}

/// Opens `name` beside `saves/`, emptied, for a fresh process's log.
pub(super) fn open_truncated(name: &str) -> Option<File> {
    let dir = crate::saves::data_root();
    let path = dir.join(name);
    let opened = std::fs::create_dir_all(&dir).and_then(|()| File::create(&path));
    match opened {
        Ok(file) => {
            info!("playtest log: {}", path.display());
            Some(file)
        }
        Err(error) => {
            warn!("could not open {}: {error}", path.display());
            None
        }
    }
}

fn filename(antag: AntagId) -> Option<&'static str> {
    match antag {
        AntagId::Cult => None, // already has cultlog.txt
        AntagId::Spy => Some("spylog.txt"),
        AntagId::Blob => Some("bloblog.txt"),
        AntagId::Ai => Some("rogueailog.txt"),
        AntagId::Changeling => Some("changelinglog.txt"),
    }
}

/// One log file per antagonist, each kept open for the process: two arcs
/// running at once write side by side, and a re-rolled arc of the same type
/// continues its predecessor's file.
#[derive(Resource, Default)]
struct AntagLog {
    started: Option<Instant>,
    logs: HashMap<AntagId, OneLog>,
}

#[derive(Default)]
struct OneLog {
    file: Option<File>,
    started: Option<Instant>,
    snapshot_due: f32,
    seen: Option<Seen>,
}

impl OneLog {
    fn open(
        antag: AntagId,
        now: f32,
        started: Instant,
        slot: Option<&crate::saves::SaveSlot>,
    ) -> OneLog {
        let mut log = OneLog {
            started: Some(started),
            snapshot_due: now,
            ..default()
        };
        let Some(name) = filename(antag) else {
            return log;
        };
        let dir = crate::saves::data_root();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            warn!(
                "could not create antagonist log directory {}: {error}",
                dir.display()
            );
            return log;
        }
        let path = dir.join(name);
        match File::create(&path) {
            Ok(file) => {
                log.file = Some(file);
                log.write(&header(&format!("{antag:?}"), slot));
                log.write("EVENT = state changed. SNAP = periodic state. t is game seconds; +time is process wall time. Module/Legacy identifies which implementation ran.");
                info!("antagonist playtest log: {}", path.display());
            }
            Err(error) => warn!("could not open {}: {error}", path.display()),
        }
        log
    }

    fn write(&mut self, line: &str) {
        let Some(file) = &mut self.file else { return };
        let stamp = self
            .started
            .map_or(0.0, |start| start.elapsed().as_secs_f64());
        let _ = writeln!(file, "+{stamp:>8.3}s {line}");
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    campaign: u64,
    lifecycle: super::ArcLifecycle,
    mode: super::Mode,
    plot: i32,
    countered: Vec<bool>,
    objectives: Vec<bool>,
    exposed_count: usize,
    reveal: super::Reveal,
    outcome: Option<super::ArcOutcome>,
    stability_band: Option<crate::instability::StabilityBand>,
    evacuated: bool,
    operation: Option<String>,
}

fn spy_status(spy: Option<&crate::spy::SpyState>, campaign: u64) -> Option<String> {
    let op = spy?.0.as_ref()?;
    if op.campaign.0 != campaign {
        return None;
    }
    Some(format!(
        "phase={:?} tamper={:?} relay={:?} cartridge={:?} custody={:?} exposed={} kit={} smoke={} tamper_clue={} extraction_warning={} cover={:?} stranded={:.0}s panel_check={:?} dispatches_left={:?} mark={:?} rapport={} mark_lost={} keycard={} covert_wait={:.0}s lie_low_left={:.0}s mark_dosed={} blood_reported={}",
        op.phase, op.tamper, op.freight, op.cartridge, op.custody,
        op.exposed, op.tamper_stock, op.disruption_stock,
        op.tamper_reported, op.crate_noticed,
        op.operative, op.stranded_for, op.panel_check_in.map(|t| t.round()),
        op.dispatches_left, op.mark, op.rapport, op.mark_lost, op.keycard, op.covert_wait, op.lie_low_left, op.mark_dosed, op.blood_reported,
    ))
}

fn changeling_status(
    changeling: Option<&crate::changeling::ChangelingState>,
    campaign: u64,
) -> Option<String> {
    let op = changeling?.0.as_ref()?;
    if op.campaign.0 != campaign {
        return None;
    }
    // State only: the clocks tick every frame, so they ride the SNAP lines
    // (`changeling_clocks`) instead of making every second an EVENT.
    let w = &op.watch;
    Some(format!(
        "phase={:?} revealed={} changing={} evidence={} victim={} victim_state={:?} victim_found={} missing_said={} victim_damage={:.0} victim_room=\"{}\" impostor={} impostor_damage={:.0} impostor_room=\"{}\" engaged={} departure_seen={} escape_warned={} hatch_warnings={} regen_allowance={} knitting={} stiff={} rupture={} security_tries={} kit={}",
        op.phase, op.revealed, op.reveal_left.is_some(), op.evidence,
        op.victim_name.as_deref().unwrap_or("none"), op.victim, op.victim_found,
        op.missing_said, op.victim_damage.total().as_f32(), w.victim_room,
        w.impostor_state, op.impostor_damage.total().as_f32(), w.impostor_room,
        w.engaged, op.departure_seen, op.escape_warned, op.hatch_warnings,
        op.regen_allowance, op.regen_left.is_some(), op.suppressed_left > 0.0,
        op.rupture, op.security.attempts, op.kit_placed,
    ))
}

fn changeling_clocks(
    changeling: Option<&crate::changeling::ChangelingState>,
    campaign: u64,
) -> String {
    changeling
        .and_then(|state| state.0.as_ref())
        .filter(|op| op.campaign.0 == campaign)
        .map(|op| {
            format!(
                " clock={:.0}s work_left={:.0}s missing_for={:.0}s chilled={:.0}s regen_left={:?} security_retry={:.0}s",
                op.clock.max(0.0),
                op.work_left.max(0.0),
                op.missing_for,
                op.suppressed_left,
                op.regen_left.map(|t| t.round()),
                op.security.retry_in,
            )
        })
        .unwrap_or_default()
}

fn blob_status(blob: Option<&crate::blob::BlobProgress>, campaign: u64) -> Option<String> {
    let blob = blob?;
    if blob.campaign?.0 != campaign {
        return None;
    }
    let run = blob.run.as_ref()?;
    let sites: Vec<_> = run
        .sites
        .iter()
        .enumerate()
        .map(|(i, state)| {
            let stage = match state.stage {
                crate::blob::SiteStage::Dormant => "dormant",
                crate::blob::SiteStage::Budding { .. } => "budding",
                crate::blob::SiteStage::Active => "active",
                crate::blob::SiteStage::Suppressed { .. } => "open",
                crate::blob::SiteStage::SuppressedBud { .. } => "suppressed_bud",
                crate::blob::SiteStage::Recovering { .. } => "recovering",
                crate::blob::SiteStage::Withering { .. } => "withering",
                crate::blob::SiteStage::Spent => "spent",
            };
            format!("{i}:{stage}/{}", state.rupture)
        })
        .collect();
    Some(format!(
        "sites=[{}] resolved={} chemical={}/{} melee={}/{} pulses={}",
        sites.join(","),
        run.resolved,
        run.effective_doses,
        run.chemical_attempts,
        run.effective_hits,
        run.melee_attempts,
        run.core_pulses,
    ))
}

fn ai_status(ai: Option<&crate::rogue_ai::AiProgress>, campaign: u64) -> Option<String> {
    let ai = ai?;
    if ai.campaign?.0 != campaign {
        return None;
    }
    let phase = |attack: crate::rogue_ai::AttackPhase| match attack {
        crate::rogue_ai::AttackPhase::Cooldown { .. } => "cooldown",
        crate::rogue_ai::AttackPhase::Warning { .. } => "warning",
        crate::rogue_ai::AttackPhase::Recovery { .. } => "recovery",
    };
    let fixtures: Vec<String> = ai
        .fixtures
        .iter()
        .map(|fixture| {
            let spot = fixture.spot.trim_start_matches("ai.");
            if fixture.isolated {
                format!("{spot}:isolated")
            } else if fixture.orphaned {
                format!("{spot}:offline")
            } else if fixture.silenced > 0.0 {
                format!("{spot}:silenced")
            } else {
                format!("{spot}:{}", phase(fixture.attack))
            }
        })
        .collect();
    Some(format!(
        "phase={:?} drift_left={:.0} sync_left={:.0} paused={:.0} discovered={} reported={} access={:?} purge=stage{}/{:?} hold={:.1} fed={} bargain={} ceasefires={} lockdown={:.0} shut_down={} consoles={} pulses={} isolations={} fixtures=[{}]",
        ai.phase,
        ai.drift_left,
        ai.sync_left,
        ai.sync_paused,
        ai.discovered,
        ai.reported.len(),
        ai.access,
        ai.purge.stage,
        ai.purge.counter,
        ai.purge.hold,
        ai.fed,
        ai.bargain.is_some(),
        ai.ceasefires.len(),
        ai.lockdown_left,
        ai.isolated,
        ai.consoles_opened,
        ai.pulses,
        ai.isolations,
        fixtures.join(","),
    ))
}

fn log_antag(
    time: Res<Time>,
    mut log: ResMut<AntagLog>,
    campaign: Option<Res<Campaign>>,
    slot: Option<Res<crate::saves::SaveSlot>>,
    shift: Option<Res<crate::orders::Shift>>,
    stability: Option<Res<crate::instability::Instability>>,
    spy: Option<Res<crate::spy::SpyState>>,
    blob: Option<Res<crate::blob::BlobProgress>>,
    ai: Option<Res<crate::rogue_ai::AiProgress>>,
    changeling: Option<Res<crate::changeling::ChangelingState>>,
    mut notes: MessageReader<super::discovery::ArcLogLine>,
) {
    let Some(roster) = campaign else { return };
    let now = time.elapsed_secs();
    let started = *log.started.get_or_insert_with(Instant::now);
    let notes: Vec<_> = notes.read().collect();
    for campaign in roster.arcs().filter(|arc| filename(arc.antag).is_some()) {
        let one = log
            .logs
            .entry(campaign.antag)
            .or_insert_with(|| OneLog::open(campaign.antag, now, started, slot.as_deref()));
        // Sightings and witness visits, before this frame's state lines.
        for note in notes.iter().filter(|note| note.antag == campaign.antag) {
            one.write(&note.line);
        }
        log_arc(
            one,
            campaign,
            now,
            shift.as_deref(),
            stability.as_deref(),
            spy.as_deref(),
            blob.as_deref(),
            ai.as_deref(),
            changeling.as_deref(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn log_arc(
    log: &mut OneLog,
    campaign: &super::CampaignArc,
    now: f32,
    shift: Option<&crate::orders::Shift>,
    stability: Option<&crate::instability::Instability>,
    spy: Option<&crate::spy::SpyState>,
    blob: Option<&crate::blob::BlobProgress>,
    ai: Option<&crate::rogue_ai::AiProgress>,
    changeling: Option<&crate::changeling::ChangelingState>,
) {
    let operation = match campaign.antag {
        AntagId::Changeling if campaign.module_owned() => {
            changeling_status(changeling, campaign.id.0)
        }
        AntagId::Spy if campaign.module_owned() => spy_status(spy, campaign.id.0),
        AntagId::Blob if campaign.module_owned() => blob_status(blob, campaign.id.0),
        AntagId::Ai if campaign.module_owned() => ai_status(ai, campaign.id.0),
        _ => None,
    };
    let seen = Seen {
        campaign: campaign.id.0,
        lifecycle: campaign.lifecycle,
        mode: campaign.mode,
        plot: campaign.plot,
        countered: campaign.countered.clone(),
        objectives: campaign.objectives.clone(),
        exposed_count: campaign.exposed.len(),
        reveal: campaign.reveal,
        outcome: campaign.outcome,
        stability_band: stability.map(|s| s.band),
        evacuated: shift.is_some_and(|s| s.evacuated),
        operation,
    };
    if log.seen.as_ref() != Some(&seen) {
        log.write(&format!(
            "EVENT t={now:.1}s campaign=#{} antag={:?} mode={:?} lifecycle={:?} plot={} countered={:?} objectives={:?} exposed={} reveal={:?} outcome={:?} stability={:?} evacuated={} {}",
            seen.campaign, campaign.antag, seen.mode, seen.lifecycle, seen.plot,
            seen.countered, seen.objectives, seen.exposed_count, seen.reveal, seen.outcome, seen.stability_band, seen.evacuated,
            seen.operation.as_deref().unwrap_or("operation=legacy/unimplemented"),
        ));
        log.seen = Some(seen.clone());
    }
    if now < log.snapshot_due {
        return;
    }
    log.snapshot_due = now + SNAPSHOT_SECONDS;
    let spy_work = spy
        .and_then(|spy| spy.0.as_ref())
        .filter(|op| op.campaign.0 == campaign.id.0)
        .map(|op| {
            format!(
                " begin_in={:.0}s work_left={:?} location={:?}",
                op.begin_in.max(0.0),
                op.work_left.map(|v| v.max(0.0)),
                op.operative_at
            )
        })
        .unwrap_or_default();
    let blob_clocks = blob
        .and_then(|blob| {
            blob.run
                .as_ref()
                .filter(|_| blob.campaign == Some(campaign.id))
        })
        .map(|run| {
            format!(
                " growth_left={:.1}s overrun_left={:?} core_attack_left={:.1}s",
                run.growth_left, run.overrun_left, run.core_attack_left
            )
        })
        .unwrap_or_default();
    let ai_clocks = ai
        .filter(|ai| ai.campaign == Some(campaign.id))
        .map(|ai| {
            format!(
                " sync_left={:.1}s sync_paused={:.1}s",
                ai.sync_left, ai.sync_paused
            )
        })
        .unwrap_or_default();
    let changeling_clocks = changeling_clocks(changeling, campaign.id.0);
    log.write(&format!(
        "SNAP t={now:.1}s | {:?} {:?} {:?} campaign #{} | stability {} | plot {} reveal {:?} outcome {:?} | shop {} | {}{spy_work}{blob_clocks}{ai_clocks}{changeling_clocks}",
        campaign.antag, campaign.mode, campaign.lifecycle, campaign.id.0,
        stability.map_or("?".to_string(), |s| format!("{:.0} {:?}", s.value, s.band)),
        campaign.plot, campaign.reveal, campaign.outcome,
        if shift.is_some_and(|s| s.accepting_orders) { "OPEN" } else { "CLOSED" },
        seen.operation.as_deref().unwrap_or("operation=legacy/unimplemented"),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn each_expansion_antagonist_has_a_distinct_log_and_cult_keeps_its_own() {
        assert_eq!(filename(AntagId::Cult), None);
        let names: HashSet<_> = [
            AntagId::Spy,
            AntagId::Blob,
            AntagId::Ai,
            AntagId::Changeling,
        ]
        .into_iter()
        .map(|id| filename(id).unwrap())
        .collect();
        assert_eq!(names.len(), 4);
        assert!(!names.contains("ailog.txt")); // utility AI owns that name
    }
}
