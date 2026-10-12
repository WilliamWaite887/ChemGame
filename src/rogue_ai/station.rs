//! JOYEUSE while it behaves: trust, its upkeep requests and the advisory
//! cooldown. Present in every career, saved with the career.

use bevy::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use super::*;

/// How the last AI arc ended, which colours the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiEnding {
    /// Purged and wiped: back to defaults, advisories rebuilding.
    Wiped,
    /// Purged and restored from backup: keeps trust, relapses sooner.
    Restored,
    /// The transfer completed and Engineering had to hard-reset it.
    Lost,
}

/// An upkeep request: deliver this much of a reagent to the core intake.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StationRequest {
    pub reagent: String,
    pub units: f32,
    pub delivered: f32,
    pub reason: String,
    pub left: f32,
    /// Posted while drifting: nothing upkeep would ever need.
    pub odd: bool,
}

/// JOYEUSE across the whole career.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiStation {
    /// 0..=1. Low trust turns sooner and harder, and lies in bargains.
    pub trust: f32,
    #[serde(default)]
    pub ending: Option<AiEnding>,
    #[serde(default)]
    pub request: Option<StationRequest>,
    /// Seconds until the next request is posted.
    #[serde(default)]
    pub request_in: Option<f32>,
    /// Seconds until the next advisory.
    #[serde(default)]
    pub hint_in: f32,
    /// Seconds the advisory database stays down after a wipe.
    #[serde(default)]
    pub relearn_left: f32,
    /// Which frontier recipe the next advisory names; cycles.
    #[serde(default)]
    pub advisory_cursor: usize,
    #[serde(default)]
    pub memory: super::dialogue::Memory,
    #[serde(default)]
    pub ambient_in: f32,
    /// Air-net vents whose maintenance duct a chemist has shut (`ai.vent.*`
    /// ids). Kept here rather than in `AiProgress`, which every arc wipes: a
    /// shut valve stays shut until a chemist reopens it.
    #[serde(default)]
    pub closed_ducts: Vec<String>,
}

impl Default for AiStation {
    fn default() -> Self {
        Self {
            trust: 0.5,
            ending: None,
            request: None,
            request_in: None,
            hint_in: 0.0,
            relearn_left: 0.0,
            advisory_cursor: 0,
            memory: default(),
            ambient_in: 0.0,
            closed_ducts: Vec::new(),
        }
    }
}

impl AiStation {
    pub(super) fn nudge(&mut self, delta: f32) {
        self.trust = (self.trust + delta).clamp(0.0, 1.0);
    }

    pub(super) fn after_loss(&mut self, script: &AiScript) {
        self.ending = Some(AiEnding::Lost);
        self.trust = script.trust.lost_to;
        self.request = None;
        self.memory = default();
        self.ambient_in = 0.0;
    }

    pub(super) fn after_purge(&mut self, script: &AiScript, ending: AiEnding) {
        self.ending = Some(ending);
        self.request = None;
        match ending {
            AiEnding::Wiped => {
                self.memory = default();
                self.ambient_in = 0.0;
                self.trust = script.trust.wiped_to;
                self.relearn_left = script.relearn_seconds;
            }
            AiEnding::Restored => {
                self.memory.restorations = self.memory.restorations.saturating_add(1);
                self.nudge(script.trust.restored_bonus);
            }
            AiEnding::Lost => {}
        }
    }
}

/// The longest a drifting JOYEUSE waits before posting its odd request.
const DRIFT_REQUEST_SECONDS: f32 = 90.0;

/// Posts upkeep requests, lapses unfilled ones and counts the cooldowns down.
/// While the arc drifts the requests turn odd; once it has turned, upkeep
/// stops (its rogue asks are bargains, made at a console).
#[allow(clippy::too_many_arguments)]
pub(super) fn tick(
    time: Res<Time>,
    campaign: Option<Res<Campaign>>,
    script: Res<Script>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    progress: Res<AiProgress>,
    mut station: ResMut<AiStation>,
    mut radio: ResMut<RadioLog>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.25);
    station.hint_in = (station.hint_in - dt).max(0.0);
    station.relearn_left = (station.relearn_left - dt).max(0.0);
    station.ambient_in = (station.ambient_in - dt).max(0.0);
    let arc_live = campaign.as_deref().is_some_and(|c| running(c, &progress));
    let drifting = arc_live && progress.phase == AiPhase::Drift;
    if arc_live && progress.hostile() {
        station.request = None;
        return;
    }
    if let Some(request) = station.request.as_mut() {
        request.left -= dt;
        if request.left <= 0.0 {
            let odd = request.odd;
            station.request = None;
            if !odd {
                station.nudge(script.trust.request_missed);
            }
            let phase = if arc_live {
                dialogue::Phase::of(&progress, &script, &station)
            } else {
                dialogue::Phase::Online
            };
            let text = station.response(
                &script,
                phase,
                dialogue::Event::Missed,
                &script.lines.request_missed,
            );
            radio.push(ops_line(&script, text).silent());
        }
        return;
    }
    let first = script.requests.first_seconds;
    let wait = station.request_in.get_or_insert(first);
    if drifting {
        // An odd request is one of the drift's tells: make sure one lands.
        *wait = wait.min(DRIFT_REQUEST_SECONDS);
    }
    *wait -= dt;
    if *wait > 0.0 {
        return;
    }
    let mut rng = rand::rng();
    let (low, high) = script.requests.every_seconds;
    station.request_in = Some(rng.random_range(low..=high.max(low)));
    let pool = if drifting {
        &script.requests.drift
    } else {
        &script.requests.online
    };
    let available = db
        .as_deref()
        .zip(knowledge.as_deref())
        .map(|(db, knowledge)| knowledge.available_reagents(db));
    let pool: Vec<_> = pool
        .iter()
        .filter(|def| {
            drifting
                || db
                    .as_deref()
                    .zip(available.as_ref())
                    .is_some_and(|(db, available)| {
                        db.reagents
                            .id_of(&def.reagent)
                            .is_some_and(|id| available.contains(&id))
                    })
        })
        .collect();
    let Some(def) = pool.choose(&mut rng) else {
        // Retry soon: no penalty for a request the crew cannot yet produce.
        station.request_in = Some(30.0);
        return;
    };
    let request = StationRequest {
        reagent: def.reagent.clone(),
        units: def.units as f32,
        delivered: 0.0,
        reason: def.reason.clone(),
        left: script.requests.patience_seconds,
        odd: drifting,
    };
    // Urgent: the top banner, not the feed. A request lost in routine
    // traffic is one the chemists never knew they missed.
    radio.push(ops_line(&script, posted_line(&script, &request, db.as_deref())).urgent());
    station.request = Some(request);
}

/// The request as the radio and consoles say it. Reagent display names come
/// from the chemistry data when it is loaded.
pub(super) fn posted_line(
    script: &AiScript,
    request: &StationRequest,
    db: Option<&crate::chem_data::ChemDb>,
) -> String {
    let name = reagent_name(db, &request.reagent);
    fill(
        &script.lines.request_posted,
        &[
            ("units", &format!("{}", request.units.round() as u32)),
            ("reagent", &name),
            ("reason", &request.reason),
        ],
    )
}

pub(super) fn open_line(
    script: &AiScript,
    request: &StationRequest,
    db: Option<&crate::chem_data::ChemDb>,
) -> String {
    let name = reagent_name(db, &request.reagent);
    let left = (request.units - request.delivered).max(0.0);
    fill(
        &script.lines.request_open,
        &[
            ("units", &format!("{}", left.round() as u32)),
            ("reagent", &name),
            ("reason", &request.reason),
            (
                "minutes",
                &format!("{}", (request.left / 60.0).ceil() as u32),
            ),
        ],
    )
}

pub(super) fn reagent_name(db: Option<&crate::chem_data::ChemDb>, key: &str) -> String {
    db.and_then(|db| {
        db.reagents
            .id_of(key)
            .map(|id| db.reagents.get(id).name.clone())
    })
    .unwrap_or_else(|| key.replace('_', " "))
}
