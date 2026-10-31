//! Physical synthesis stages. These are parts of one public recipe, not new recipes.

use crate::{ReactionDef, ReactionId, ReagentId, Units};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageRole {
    #[default]
    Formation,
    Maturation,
    Finish,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedGuardDef {
    pub reagent: String,
    pub maximum_fraction: f32,
    /// None reduces the finished material's quality; Some produces inactive waste.
    #[serde(default)]
    pub waste: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessStageDef {
    pub title: String,
    #[serde(default)]
    pub role: StageRole,
    pub reaction: ReactionDef,
    #[serde(default)]
    pub feed_guard: Option<FeedGuardDef>,
    /// Maturation accelerates with heat, while some unfinished material degrades.
    #[serde(default)]
    pub warm_tradeoff: bool,
}

#[derive(Clone, Debug)]
pub struct FeedGuard {
    pub reagent: ReagentId,
    pub maximum_fraction: f32,
    pub waste: Option<ReagentId>,
}

#[derive(Clone, Debug)]
pub struct ProcessStage {
    pub parent: ReactionId,
    pub ordinal: usize,
    pub title: String,
    pub role: StageRole,
    pub feed_guard: Option<FeedGuard>,
    pub warm_tradeoff: bool,
    pub fault: bool,
    /// Converts normalized private conversion units back to the public formula.
    pub public_scale_denominator: Units,
}

/// Exact physical progress, including consumption, separate from public discovery.
#[derive(Clone, Debug, PartialEq)]
pub struct StageEvent {
    pub reaction: ReactionId,
    pub stage: usize,
    pub scale: Units,
    pub off_spec: bool,
}

/// Manufacturing evidence. Scanning and packaging never create this record.
#[derive(Clone, Debug, PartialEq)]
pub struct ProductionEvent {
    pub reaction: ReactionId,
    pub consumed: Vec<(ReagentId, Units)>,
    pub catalysts: Vec<(ReagentId, Units)>,
    pub products: Vec<(ReagentId, Units)>,
    pub purity: f32,
    pub successful: bool,
}
