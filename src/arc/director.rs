//! Stability-directed admission of simultaneous antagonist arcs
//! (`docs/antagonist-expansion-plan.md` section 18, packet M0).
//!
//! **Contract only: nothing here admits an arc.** Selection still goes through
//! `assign_campaign`/`reroll_campaign` with `max_active` at one, except the
//! debug overlap save (M2), whose forced pair must pass [`candidate`]. This module
//! keeps the saved clocks a future director needs, answers "could another arc
//! arrive now, and which?" with pure functions, and writes the answer to
//! `rosterlog.txt` so playtests show what the director *would* have done.
//!
//! The band ceilings are ceilings, not quotas: an open slot never spawns
//! anything by itself. Clocks tick on virtual time, so the singleplayer pause
//! stops them and a save/reload resumes them where they were.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::time::Instant;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::instability::StabilityBand;
use crate::player::Chemist;

/// A lower band must hold this long before its extra slot counts.
pub const BAND_SETTLE_SECONDS: f32 = 60.0;
/// Minimum gap between two major arrivals.
pub const ARRIVAL_SPACING_SECONDS: f32 = 120.0;
/// Quiet after any major arc resolves.
pub const QUIET_AFTER_RESOLUTION_SECONDS: f32 = 90.0;
/// Resolved arcs remembered for variety and the log; unresolved ones are
/// never trimmed.
const HISTORY_LEN: usize = 8;
const SNAPSHOT_SECONDS: f32 = 20.0;
const VERDICT_SECONDS: f32 = 1.0;

/// Arcs whose saved state, world entities and cleanup are already keyed to
/// their own campaign, so they could share the station with another. Cult's
/// legacy plot/counter/showdown readers still assume the primary arc (M4), AI
/// borrows Blob's map spots, and Changeling has no replacement yet.
const OVERLAP_READY: &[AntagId] = &[AntagId::Spy, AntagId::Blob];

/// Most unresolved major arcs a band permits. `Evacuating` admits nothing.
pub fn ceiling(band: StabilityBand) -> usize {
    match band {
        StabilityBand::Stable => 1,
        StabilityBand::Strained => 2,
        StabilityBand::Unstable => 3,
        StabilityBand::Critical => 5,
        StabilityBand::Evacuating => 0,
    }
}

/// How many arcs may run an immediate high-attention attack, escape or
/// countdown at once: one solo, two in co-op. Schedules pressure, never arc
/// existence; nothing leases against it yet.
pub fn pressure_budget(chemists: usize) -> usize {
    if chemists > 1 {
        2
    } else {
        1
    }
}

/// Why another arc cannot arrive right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Evacuating,
    Paused,
    /// A resolved arc still holds its roster slot: its ending report and the
    /// re-roll cooldown are still playing out.
    EndingPending,
    AtCeiling,
    BandSettling,
    ArrivalSpacing,
    Quiet,
    AlreadyActive,
    NotOverlapReady,
    SiteConflict,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arrival {
    pub id: CampaignId,
    pub antag: AntagId,
    pub outcome: Option<ArcOutcome>,
}

/// Authority-only, saved in `progress.ron`. Never replicated.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Admission {
    /// Next unused campaign id, monotonic across the career. `0` until the
    /// first arc is seen.
    pub next_id: u64,
    pub band: StabilityBand,
    pub band_seconds: f32,
    /// `None` = never happened this career.
    pub since_arrival: Option<f32>,
    pub since_resolution: Option<f32>,
    pub history: Vec<Arrival>,
}

impl Admission {
    /// Advances the clocks by `dt` and folds in the roster as it is now.
    /// Returns what changed, as log text.
    pub fn observe(
        &mut self,
        dt: f32,
        band: StabilityBand,
        arcs: &[(CampaignId, AntagId, Option<ArcOutcome>)],
    ) -> Vec<String> {
        let mut events = Vec::new();
        if band == self.band {
            self.band_seconds += dt;
        } else {
            events.push(format!("band {:?}->{:?}", self.band, band));
            self.band = band;
            self.band_seconds = 0.0;
        }
        for clock in [&mut self.since_arrival, &mut self.since_resolution]
            .into_iter()
            .flatten()
        {
            *clock += dt;
        }
        for &(id, antag, outcome) in arcs {
            self.next_id = self.next_id.max(id.0.saturating_add(1));
            match self.history.iter_mut().find(|seen| seen.id == id) {
                None => {
                    self.history.push(Arrival { id, antag, outcome });
                    self.since_arrival = Some(0.0);
                    events.push(format!("arrival campaign=#{} antag={antag:?}", id.0));
                }
                Some(seen) if seen.outcome.is_none() && outcome.is_some() => {
                    seen.outcome = outcome;
                    self.since_resolution = Some(0.0);
                    events.push(format!(
                        "resolved campaign=#{} antag={antag:?} outcome={outcome:?}",
                        id.0
                    ));
                }
                Some(_) => {}
            }
        }
        while self.history.len() > HISTORY_LEN {
            let Some(oldest) = self.history.iter().position(|a| a.outcome.is_some()) else {
                break;
            };
            self.history.remove(oldest);
        }
        events
    }

    /// Station-wide conditions for any new arrival.
    pub fn station_gate(
        &self,
        unresolved: usize,
        paused: bool,
        ending_pending: bool,
    ) -> Result<(), Rejection> {
        let waiting = |clock: Option<f32>, needed: f32| clock.is_some_and(|t| t < needed);
        if self.band == StabilityBand::Evacuating {
            Err(Rejection::Evacuating)
        } else if paused {
            Err(Rejection::Paused)
        } else if ending_pending {
            Err(Rejection::EndingPending)
        } else if unresolved >= ceiling(self.band) {
            Err(Rejection::AtCeiling)
        } else if self.band_seconds < BAND_SETTLE_SECONDS {
            Err(Rejection::BandSettling)
        } else if waiting(self.since_arrival, ARRIVAL_SPACING_SECONDS) {
            Err(Rejection::ArrivalSpacing)
        } else if waiting(self.since_resolution, QUIET_AFTER_RESOLUTION_SECONDS) {
            Err(Rejection::Quiet)
        } else {
            Ok(())
        }
    }
}

/// Whether `antag` could join the unresolved `active` arcs. `claims` names
/// the map spots each antagonist occupies.
pub fn candidate(
    antag: AntagId,
    active: &[AntagId],
    claims: &HashMap<AntagId, Vec<String>>,
) -> Result<(), Rejection> {
    if active.contains(&antag) {
        return Err(Rejection::AlreadyActive);
    }
    if active.is_empty() {
        return Ok(());
    }
    if !OVERLAP_READY.contains(&antag) || active.iter().any(|a| !OVERLAP_READY.contains(a)) {
        return Err(Rejection::NotOverlapReady);
    }
    let mine = claims.get(&antag).map_or(&[][..], Vec::as_slice);
    let taken = active
        .iter()
        .filter_map(|a| claims.get(a))
        .flatten()
        .any(|spot| mine.contains(spot));
    if taken {
        return Err(Rejection::SiteConflict);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Live tracking and rosterlog.txt
// ---------------------------------------------------------------------------

pub(super) fn register(app: &mut App) {
    app.init_resource::<Admission>()
        .init_resource::<RosterLog>()
        .add_systems(
            Update,
            track_admission
                .after(super::reroll_campaign)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// Map spots each antagonist's authored content occupies.
pub(super) fn claims(
    blob: Option<&crate::blob::Script>,
    spy: Option<&crate::spy::Script>,
) -> HashMap<AntagId, Vec<String>> {
    let mut claims = HashMap::new();
    claims.insert(
        AntagId::Ai,
        crate::rogue_ai::CLAIMED
            .iter()
            .map(|s| s.to_string())
            .collect(),
    );
    if let Some(blob) = blob {
        claims.insert(
            AntagId::Blob,
            blob.sites.iter().map(|s| s.spot.clone()).collect(),
        );
    }
    if let Some(spy) = spy {
        claims.insert(
            AntagId::Spy,
            spy.sites.iter().map(|s| s.spot.clone()).collect(),
        );
    }
    claims
}

#[derive(Resource, Default)]
struct RosterLog {
    file: Option<File>,
    started: Option<Instant>,
    snapshot_due: f32,
    verdict_due: f32,
    last_verdict: String,
}

impl RosterLog {
    fn write(&mut self, line: &str) {
        let Some(file) = &mut self.file else { return };
        let stamp = self
            .started
            .map_or(0.0, |start| start.elapsed().as_secs_f64());
        let _ = writeln!(file, "+{stamp:>8.3}s {line}");
    }
}

#[allow(clippy::too_many_arguments)]
fn track_admission(
    time: Res<Time<Virtual>>,
    campaign: Option<Res<Campaign>>,
    stability: Option<Res<crate::instability::Instability>>,
    slot: Option<Res<crate::saves::SaveSlot>>,
    blob: Option<Res<crate::blob::Script>>,
    spy: Option<Res<crate::spy::Script>>,
    chemists: Query<(), With<Chemist>>,
    mut state: ResMut<Admission>,
    mut log: ResMut<RosterLog>,
) {
    let (Some(campaign), Some(stability)) = (campaign, stability) else {
        return;
    };
    let arcs: Vec<_> = campaign
        .active
        .iter()
        .map(|arc| (arc.id, arc.antag, arc.outcome))
        .collect();
    let events = state.observe(time.delta_secs(), stability.band, &arcs);

    if log.started.is_none() {
        log.started = Some(Instant::now());
        log.file = super::debug_log::open_truncated("rosterlog.txt");
        let header = super::debug_log::header("Roster director", slot.as_deref());
        log.write(&header);
        log.write("VERDICT = what an admission check would answer now (nothing is admitted in M0). EVENT = arrival/resolution/band change. SNAP = periodic clocks. t is game seconds.");
    }
    let now = time.elapsed_secs();
    for event in &events {
        log.write(&format!("EVENT t={now:.1}s {event}"));
    }

    if events.is_empty() && now < log.verdict_due {
        return;
    }
    log.verdict_due = now + VERDICT_SECONDS;
    let unresolved: Vec<_> = arcs.iter().filter(|a| a.2.is_none()).collect();
    let active: Vec<_> = unresolved.iter().map(|a| a.1).collect();
    let gate = state.station_gate(
        unresolved.len(),
        time.is_paused(),
        unresolved.len() < arcs.len(),
    );
    let claims = claims(blob.as_deref(), spy.as_deref());
    let candidates: Vec<_> = AntagId::ALL
        .iter()
        .map(|&antag| match candidate(antag, &active, &claims) {
            Ok(()) => format!("{antag:?}:ok"),
            Err(why) => format!("{antag:?}:{why:?}"),
        })
        .collect();
    let ids: Vec<_> = unresolved
        .iter()
        .map(|(id, antag, _)| format!("#{} {antag:?}", id.0))
        .collect();
    let verdict = format!(
        "band={:?} ceiling={} unresolved=[{}] gate={} candidates=[{}]",
        state.band,
        ceiling(state.band),
        ids.join(", "),
        gate.map_or_else(|why| format!("{why:?}"), |()| "open".into()),
        candidates.join(" "),
    );
    if verdict != log.last_verdict {
        log.write(&format!(
            "VERDICT t={now:.1}s stability={:.0} {verdict}",
            stability.value
        ));
        log.last_verdict = verdict;
    }

    if now < log.snapshot_due {
        return;
    }
    log.snapshot_due = now + SNAPSHOT_SECONDS;
    let clock = |c: Option<f32>| c.map_or("never".to_string(), |t| format!("{t:.0}s"));
    let history: Vec<_> = state
        .history
        .iter()
        .map(|a| format!("#{} {:?} {:?}", a.id.0, a.antag, a.outcome))
        .collect();
    let chemists = chemists.iter().count();
    let snap = format!(
        "SNAP t={now:.1}s stability={:.0} band={:?} for {:.0}s | chemists={} pressure_budget={} | next_id={} since_arrival={} since_resolution={} | history=[{}]",
        stability.value,
        state.band,
        state.band_seconds,
        chemists,
        pressure_budget(chemists),
        state.next_id,
        clock(state.since_arrival),
        clock(state.since_resolution),
        history.join(", "),
    );
    log.write(&snap);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(band: StabilityBand) -> Admission {
        Admission {
            band,
            band_seconds: BAND_SETTLE_SECONDS,
            ..default()
        }
    }

    #[test]
    fn ceilings_rise_as_stability_falls_and_evacuation_admits_nothing() {
        use StabilityBand::*;
        let caps: Vec<_> = [Stable, Strained, Unstable, Critical, Evacuating]
            .map(ceiling)
            .into();
        assert_eq!(caps, [1, 2, 3, 5, 0]);
    }

    #[test]
    fn a_stable_station_stays_single_arc() {
        let state = settled(StabilityBand::Stable);
        assert_eq!(state.station_gate(0, false, false), Ok(()));
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::AtCeiling)
        );
        assert_eq!(
            settled(StabilityBand::Strained).station_gate(1, false, false),
            Ok(())
        );
    }

    #[test]
    fn a_new_band_must_settle_before_its_slot_opens() {
        let mut state = settled(StabilityBand::Stable);
        state.observe(1.0, StabilityBand::Strained, &[]);
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::BandSettling)
        );
        state.observe(BAND_SETTLE_SECONDS, StabilityBand::Strained, &[]);
        assert_eq!(state.station_gate(1, false, false), Ok(()));
    }

    #[test]
    fn arrivals_and_resolutions_arm_their_clocks_once() {
        let mut state = settled(StabilityBand::Strained);
        let blob = (CampaignId(4), AntagId::Blob, None);
        assert_eq!(
            state.observe(0.0, StabilityBand::Strained, &[blob]).len(),
            1
        );
        assert!(state
            .observe(1.0, StabilityBand::Strained, &[blob])
            .is_empty());
        assert_eq!(state.next_id, 5);
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::ArrivalSpacing)
        );

        state.observe(ARRIVAL_SPACING_SECONDS, StabilityBand::Strained, &[blob]);
        assert_eq!(state.station_gate(1, false, false), Ok(()));

        let won = (
            CampaignId(4),
            AntagId::Blob,
            Some(ArcOutcome::StoppedDirectly),
        );
        assert_eq!(state.observe(0.0, StabilityBand::Strained, &[won]).len(), 1);
        assert!(state
            .observe(0.0, StabilityBand::Strained, &[won])
            .is_empty());
        assert_eq!(state.station_gate(0, false, false), Err(Rejection::Quiet));
        state.observe(
            QUIET_AFTER_RESOLUTION_SECONDS,
            StabilityBand::Strained,
            &[won],
        );
        assert_eq!(state.station_gate(0, false, false), Ok(()));
    }

    #[test]
    fn pause_evacuation_and_a_pending_ending_block_arrivals() {
        let state = settled(StabilityBand::Critical);
        assert_eq!(state.station_gate(0, true, false), Err(Rejection::Paused));
        assert_eq!(
            state.station_gate(0, false, true),
            Err(Rejection::EndingPending)
        );
        assert_eq!(
            settled(StabilityBand::Evacuating).station_gate(0, false, false),
            Err(Rejection::Evacuating)
        );
    }

    #[test]
    fn history_trims_resolved_arcs_but_never_an_unresolved_one() {
        let mut state = Admission::default();
        let live = (CampaignId(1), AntagId::Cult, None);
        state.observe(0.0, StabilityBand::Stable, &[live]);
        for id in 2..20 {
            let done = (
                CampaignId(id),
                AntagId::Spy,
                Some(ArcOutcome::PlotSucceeded),
            );
            state.observe(0.0, StabilityBand::Stable, &[live, done]);
        }
        assert_eq!(state.history.len(), HISTORY_LEN);
        assert!(state.history.iter().any(|a| a.id == CampaignId(1)));
        assert_eq!(state.next_id, 20);
    }

    #[test]
    fn candidates_need_one_per_type_overlap_readiness_and_free_sites() {
        let mut spots = HashMap::new();
        spots.insert(
            AntagId::Blob,
            vec!["blob.core".to_string(), "blob.d_hall1".into()],
        );
        spots.insert(AntagId::Spy, vec!["spy.locker".to_string()]);
        spots.insert(AntagId::Ai, vec!["blob.d_hall1".to_string()]);

        assert_eq!(candidate(AntagId::Cult, &[], &spots), Ok(()));
        assert_eq!(
            candidate(AntagId::Blob, &[AntagId::Blob], &spots),
            Err(Rejection::AlreadyActive)
        );
        assert_eq!(candidate(AntagId::Spy, &[AntagId::Blob], &spots), Ok(()));
        assert_eq!(
            candidate(AntagId::Spy, &[AntagId::Cult], &spots),
            Err(Rejection::NotOverlapReady)
        );
        assert_eq!(
            candidate(AntagId::Changeling, &[AntagId::Spy], &spots),
            Err(Rejection::NotOverlapReady)
        );

        // Site conflict is judged on its own, independent of readiness.
        assert!(mine_overlaps(&spots, AntagId::Ai, AntagId::Blob));
        assert!(!mine_overlaps(&spots, AntagId::Spy, AntagId::Blob));
    }

    fn mine_overlaps(spots: &HashMap<AntagId, Vec<String>>, a: AntagId, b: AntagId) -> bool {
        spots[&a].iter().any(|s| spots[&b].contains(s))
    }

    #[test]
    fn the_live_map_separates_spy_ai_and_blob() {
        let blob: crate::blob::BlobScript =
            ron::from_str(&std::fs::read_to_string("assets/data/station.blob.ron").unwrap())
                .unwrap();
        let spy: crate::spy::SpyScript =
            ron::from_str(&std::fs::read_to_string("assets/data/station.spy.ron").unwrap())
                .unwrap();
        let blob = crate::threat::Authored(blob);
        let spy = crate::threat::Authored(spy);
        let spots = claims(Some(&blob), Some(&spy));
        assert_eq!(candidate(AntagId::Spy, &[AntagId::Blob], &spots), Ok(()));
        // The AI's fixtures are station equipment with their own markers.
        assert!(!mine_overlaps(&spots, AntagId::Ai, AntagId::Blob));
        assert!(!mine_overlaps(&spots, AntagId::Ai, AntagId::Spy));
    }

    #[test]
    fn saves_without_admission_state_load_as_default() {
        let state: Admission = ron::from_str("()").unwrap();
        assert_eq!(state, Admission::default());
        let round: Admission =
            ron::from_str(&ron::to_string(&settled(StabilityBand::Unstable)).unwrap()).unwrap();
        assert_eq!(round, settled(StabilityBand::Unstable));
    }

    #[test]
    fn pressure_budget_is_one_solo_two_in_coop() {
        assert_eq!([0, 1, 2, 4].map(pressure_budget), [1, 1, 2, 2]);
    }
}
