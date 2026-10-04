//! Authored character responses. Selection and memory belong to the authority.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::{AiPhase, AiProgress, AiScript, AiStation};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Event {
    Role,
    Request,
    NoRequest,
    History,
    Transfer,
    Ambient,
    UpkeepFilled,
    OddFilled,
    Missed,
    BargainKept,
    BargainBroken,
    Isolation,
    ForcedAccess,
    Thermal,
    Shield,
    Choice,
    Restored,
    Wiped,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Phase {
    Online,
    DriftEarly,
    Drift,
    DriftLate,
    Hostile,
}

impl Phase {
    pub(super) fn of(progress: &AiProgress, script: &AiScript, station: &AiStation) -> Self {
        if progress.campaign.is_none() || progress.isolated {
            Self::Online
        } else if progress.phase == AiPhase::Drift {
            // Save the admission duration so changing trust cannot reverse the
            // voice progression. Older saves fall back to their tuned duration.
            let total = if progress.drift_total > 0.0 {
                progress.drift_total
            } else {
                script.drift_at(station)
            }
            .max(1.0);
            let remaining = progress.drift_left / total;
            if remaining > 2.0 / 3.0 {
                Self::DriftEarly
            } else if remaining > 1.0 / 3.0 {
                Self::Drift
            } else {
                Self::DriftLate
            }
        } else {
            Self::Hostile
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Trust {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Recall {
    Upkeep,
    OddRequest,
    Restoration,
    KeptBargain,
    BrokenBargain,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Line {
    pub event: Event,
    #[serde(default)]
    pub phase: Option<Phase>,
    #[serde(default)]
    pub trust: Option<Trust>,
    #[serde(default)]
    pub recall: Option<Recall>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub upkeep_filled: u32,
    pub odd_filled: u32,
    pub restorations: u32,
    pub last_bargain_kept: Option<bool>,
    pub last_lines: BTreeMap<String, usize>,
}

impl AiStation {
    /// Most specific eligible group wins; cycle within that group, skipping
    /// the previous line even when context changed since the last response.
    pub(super) fn say(&mut self, script: &AiScript, phase: Phase, event: Event) -> Option<String> {
        let trust = if self.trust < 0.33 {
            Trust::Low
        } else if self.trust > 0.67 {
            Trust::High
        } else {
            Trust::Medium
        };
        let recalled = |cue| match cue {
            Recall::Upkeep => self.memory.upkeep_filled > 0,
            Recall::OddRequest => self.memory.odd_filled > 0,
            Recall::Restoration => self.memory.restorations > 0,
            Recall::KeptBargain => self.memory.last_bargain_kept == Some(true),
            Recall::BrokenBargain => self.memory.last_bargain_kept == Some(false),
        };
        let eligible: Vec<_> = script
            .dialogue
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.event == event
                    && !line.text.trim().is_empty()
                    && line.phase.is_none_or(|p| p == phase)
                    && line.trust.is_none_or(|t| t == trust)
                    && line.recall.is_none_or(recalled)
            })
            .collect();
        let weight = |line: &Line| {
            2 * u8::from(line.phase.is_some())
                + u8::from(line.trust.is_some())
                + match line.recall {
                    Some(Recall::Restoration) => 16,
                    Some(Recall::KeptBargain | Recall::BrokenBargain) => 12,
                    Some(Recall::OddRequest) => 8,
                    Some(Recall::Upkeep) => 4,
                    None => 0,
                }
        };
        let highest = eligible.iter().map(|(_, line)| weight(line)).max()?;
        let pool: Vec<_> = eligible
            .into_iter()
            .filter(|(_, line)| weight(line) == highest)
            .collect();
        let key = format!("{event:?}");
        let last = self.memory.last_lines.get(&key).copied();
        let previous = last.and_then(|index| script.dialogue.get(index));
        let different =
            |line: &&(usize, &Line)| previous.is_none_or(|previous| previous.text != line.1.text);
        let selected = pool
            .iter()
            .filter(different)
            .find(|(index, _)| last.is_none_or(|last| *index > last))
            .or_else(|| pool.iter().find(different))
            .unwrap_or(&pool[0]);
        self.memory.last_lines.insert(key, selected.0);
        Some(selected.1.text.clone())
    }

    pub(super) fn response(
        &mut self,
        script: &AiScript,
        phase: Phase,
        event: Event,
        operational: &str,
    ) -> String {
        match self.say(script, phase, event) {
            Some(line) => format!("{operational}\n{line}"),
            None => operational.to_string(),
        }
    }
}
