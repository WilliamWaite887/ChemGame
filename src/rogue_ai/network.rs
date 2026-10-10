//! The fixture tree: what the AI can seize next, and what an isolation cuts.
//!
//! Every fixture has a parent in `station.ai.ron`, ending at the core. The AI
//! can only reach a fixture through a live parent, so isolating a hub or the
//! Bridge terminal takes its whole branch offline at once: the player chooses
//! which capability to remove, and pays the walk to the defended root for it.

use bevy::prelude::*;
use rand::prelude::*;

use super::*;
use crate::orders::Department;

/// How many fixtures the AI should hold by now, isolated ones included, so
/// cutting one never frees a slot: an early response keeps it small.
pub(super) fn wanted(progress: &AiProgress, script: &AiScript, chemists: usize) -> usize {
    let elapsed = (script.sync_seconds - progress.sync_left).max(0.0);
    // A second chemist is a second front: it spreads a little faster.
    let every = script.spread_seconds / (1.0 + 0.25 * chemists.saturating_sub(1) as f32);
    (progress.turned_with as usize + (elapsed / every.max(1.0)) as usize).min(script.max_seized)
}

/// Free fixtures the AI could take now: those whose parent it holds. A vent
/// behind a shut maintenance duct (`closed`) is off the air net entirely.
pub(super) fn eligible<'a>(
    progress: &AiProgress,
    script: &'a AiScript,
    closed: &[String],
) -> Vec<&'a str> {
    script
        .fixtures
        .iter()
        .filter(|fixture| progress.fixture(&fixture.id).is_none())
        .filter(|fixture| !closed.contains(&fixture.id))
        .filter(|fixture| {
            fixture.parent == CORE
                || progress
                    .fixture(&fixture.parent)
                    .is_some_and(RogueFixture::live)
        })
        .map(|fixture| fixture.id.as_str())
        .collect()
}

/// Seizes free fixtures until it holds `wanted`. Each pick leans towards
/// where a chemist last cut something, else where a camera last saw one, so
/// the AI grows towards the people fighting it.
pub(super) fn seize(
    progress: &mut AiProgress,
    spots: &CrisisSpots,
    script: &AiScript,
    closed: &[String],
    wanted: usize,
    rng: &mut impl Rng,
) {
    let Some(core) = spots.get(CORE).map(|at| at.translation) else {
        return;
    };
    let wanted = wanted.min(script.max_seized);
    let first = progress.fixtures.is_empty();
    while progress.fixtures.len() < wanted {
        let toward = progress
            .pull
            .or(progress.last_seen)
            .map(Vec3::from_array)
            .unwrap_or(core);
        let mut options: Vec<(&str, f32)> = eligible(progress, script, closed)
            .into_iter()
            .filter_map(|id| {
                spots
                    .get(id)
                    .map(|at| (id, at.translation.distance(toward)))
            })
            .collect();
        options.sort_by(|a, b| a.1.total_cmp(&b.1));
        let nearest = &options[..options.len().min(2)];
        let Some((spot, _)) = nearest.choose(rng) else {
            break;
        };
        let stagger = progress.fixtures.len();
        progress.fixtures.push(RogueFixture::seized(spot, stagger));
    }
    if first {
        progress.turned_with = progress.fixtures.len() as u32;
    }
}

/// Every fixture below `spot` in the tree.
pub(super) fn descendants<'a>(script: &'a AiScript, spot: &str) -> Vec<&'a str> {
    let mut found: Vec<&str> = Vec::new();
    let mut frontier = vec![spot.to_string()];
    while let Some(parent) = frontier.pop() {
        for child in script
            .fixtures
            .iter()
            .filter(|fixture| fixture.parent == parent)
        {
            if !found.contains(&child.id.as_str()) {
                found.push(&child.id);
                frontier.push(child.id.clone());
            }
        }
    }
    found
}

/// Seconds a vent relinked through a reopened duct waits before it can fire,
/// the same as a fresh seizure's.
const RELINK_COOLDOWN: f32 = 8.0;

/// Whether the AI can still reach `spot` from above: its parent is the core
/// or a fixture the AI holds live.
fn parent_live(progress: &AiProgress, script: &AiScript, spot: &str) -> bool {
    script
        .fixtures
        .iter()
        .find(|fixture| fixture.id == spot)
        .is_some_and(|fixture| {
            fixture.parent == CORE
                || progress
                    .fixture(&fixture.parent)
                    .is_some_and(RogueFixture::live)
        })
}

/// Pulls the handle on a seized fixture: it goes dark for good, and every
/// seized fixture below it loses its link. Returns false if it was not live.
/// A vent cut only by its shut duct still counts: its parent is live, and
/// reopening the duct would hand it straight back.
pub(super) fn isolate(progress: &mut AiProgress, script: &AiScript, spot: &str) -> bool {
    let reachable = parent_live(progress, script, spot);
    let Some(fixture) = progress
        .fixtures
        .iter_mut()
        .find(|fixture| fixture.spot == spot)
    else {
        return false;
    };
    if fixture.isolated || (fixture.orphaned && !reachable) {
        return false;
    }
    fixture.isolated = true;
    fixture.attack = AttackPhase::Recovery {
        left: ATTACK_RECOVERY,
    };
    progress.isolations = progress.isolations.saturating_add(1);
    let below = descendants(script, spot);
    for fixture in &mut progress.fixtures {
        if below.contains(&fixture.spot.as_str()) && !fixture.isolated {
            fixture.orphaned = true;
        }
    }
    true
}

/// A shut maintenance duct takes its vent off the air net: a vent the AI
/// holds goes dark with its handle still up. Reopening relinks it while its
/// air handler is live, so a shut duct holds a vent rather than killing it;
/// the handle stays the cure. Returns whether a held vent was relinked.
pub(super) fn set_duct(
    progress: &mut AiProgress,
    script: &AiScript,
    vent: &str,
    open: bool,
) -> bool {
    let reachable = parent_live(progress, script, vent);
    let Some(fixture) = progress
        .fixtures
        .iter_mut()
        .find(|fixture| fixture.spot == vent)
    else {
        return false;
    };
    if fixture.isolated {
        return false;
    }
    if !open {
        fixture.orphaned = true;
        return false;
    }
    if !fixture.orphaned || !reachable {
        return false;
    }
    fixture.orphaned = false;
    fixture.attack = AttackPhase::Cooldown {
        left: RELINK_COOLDOWN,
    };
    true
}

/// The department a fixture's id names, if any.
pub(crate) fn department_of(spot: &str) -> Option<Department> {
    let name = spot.rsplit('.').next()?;
    let name = name.split('_').next()?;
    Some(match name {
        "medical" => Department::Medical,
        "security" => Department::Security,
        "engineering" | "atmos" => Department::Engineering,
        "cargo" => Department::Cargo,
        "service" => Department::Service,
        "botany" => Department::Botany,
        "bridge" => Department::Bridge,
        _ => return None,
    })
}

/// Departments whose terminal the AI holds right now.
pub(super) fn seized_departments(progress: &AiProgress) -> Vec<Department> {
    let mut found: Vec<Department> = progress
        .fixtures
        .iter()
        .filter(|fixture| fixture.live() && fixture.spot.starts_with(TERMINALS))
        .filter_map(|fixture| department_of(&fixture.spot))
        .collect();
    found.sort_by_key(|department| *department as u8);
    found.dedup();
    found
}

/// A seized department terminal slows that department's work, like Blob
/// coverage does, until it is isolated or the AI agrees to a ceasefire.
pub(super) fn interference(
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    supplies: Option<ResMut<crate::utility_ai::DepartmentSupplies>>,
) {
    let Some(mut supplies) = supplies else { return };
    let mut covered = std::collections::HashMap::new();
    if hostile(campaign.as_deref(), &progress) {
        for department in seized_departments(&progress) {
            if !progress
                .ceasefires
                .iter()
                .any(|ceasefire| ceasefire.department == department)
            {
                covered.insert(department, 1.0);
            }
        }
    }
    supplies.set_interference(covered);
}
