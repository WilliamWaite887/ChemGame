//! Finite, connected Blob territory with an authority-owned run, replicated
//! world sites, chemistry openings, and validated melee rupture.

use std::collections::HashSet;

use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::containers::{item_in_hand, Container, ContainerKind, InventorySlot};
use crate::door::Door;
use crate::hazards::{HazardFelt, HazardKind};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::threat;

#[cfg(debug_assertions)]
pub(crate) mod visual_review;

pub struct BlobPlugin;

impl Plugin for BlobPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(debug_assertions)]
        visual_review::register(app);
        app.add_plugins(threat::ScriptPlugin::<BlobScript>::new(
            "data/station.blob.ron",
            "blob.ron",
        ))
        .init_resource::<BlobProgress>()
        .add_systems(OnEnter(crate::AppState::Playing), load_blob_visuals)
        .add_message::<BlobHit>()
        .add_systems(
            Update,
            (
                (
                    inspect_sites,
                    apply_chemistry,
                    receive_strikes,
                    drive_front,
                    sync_world,
                )
                    .chain()
                    .run_if(crate::net::is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(blob_active),
                (dress_sites, animate_sites, animate_trace_pieces).chain(),
            )
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

fn blob_active(campaign: Option<Res<Campaign>>) -> bool {
    campaign.is_some_and(|campaign| campaign.antag == AntagId::Blob && campaign.module_owned())
}

type Script = threat::Authored<BlobScript>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SiteRole {
    Core,
    Supply,
    Joint,
    Surface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SiteMount {
    Floor,
    Wall,
    Ceiling,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SiteDef {
    pub id: String,
    /// Stable map-authored placement, independent of the save id.
    pub spot: String,
    pub role: SiteRole,
    pub mount: SiteMount,
    /// The one feeding site closer to the core. This first slice is a tree;
    /// two fronts branch from the supply node without wall-crossing shortcuts.
    pub parent: Option<String>,
    /// A child on the far side of this actual maintenance airlock may bud
    /// only while the door is open; its parent presses the leaves apart.
    pub door_bridge: Option<String>,
    pub initially_active: bool,
}

#[derive(Asset, TypePath, Clone, Debug, Deserialize)]
pub struct BlobScript {
    pub sites: Vec<SiteDef>,
    pub treatment: String,
    pub treatment_units: f32,
    pub overrun_seconds: f32,
    pub core_attack_seconds: f32,
    pub core_warning_seconds: f32,
    pub core_attack_brute: i32,
    pub growth_seconds: f32,
    pub bud_seconds: f32,
    pub suppression_seconds: f32,
    pub wither_seconds: f32,
    pub joint_strikes: u8,
    pub core_strikes: u8,
}

impl BlobScript {
    pub fn validate(&self) -> Result<(), String> {
        if self.sites.len() < 4 || self.sites.len() > 12 {
            return Err("Blob greybox needs 4..=12 finite sites".into());
        }
        if [
            self.growth_seconds,
            self.bud_seconds,
            self.suppression_seconds,
            self.wither_seconds,
            self.treatment_units,
            self.overrun_seconds,
            self.core_attack_seconds,
            self.core_warning_seconds,
        ]
        .into_iter()
        .any(|seconds| !seconds.is_finite() || seconds <= 0.0)
            || self.joint_strikes == 0
            || self.core_strikes == 0
            || self.core_attack_brute <= 0
            || self.core_warning_seconds >= self.core_attack_seconds
            || self.treatment.trim().is_empty()
        {
            return Err("Blob timers and strike requirements must be positive".into());
        }
        let mut ids = HashSet::new();
        let mut spots = HashSet::new();
        for site in &self.sites {
            if site.id.trim().is_empty() || !ids.insert(site.id.as_str()) {
                return Err(format!("duplicate or empty Blob site id: {}", site.id));
            }
            if site.spot.trim().is_empty() || !spots.insert(site.spot.as_str()) {
                return Err(format!("duplicate or empty Blob map spot: {}", site.spot));
            }
        }
        if self
            .sites
            .iter()
            .filter(|site| site.role == SiteRole::Core)
            .count()
            != 1
        {
            return Err("Blob graph must have exactly one core".into());
        }
        for (index, site) in self.sites.iter().enumerate() {
            if site.role == SiteRole::Core {
                if site.parent.is_some() || !site.initially_active {
                    return Err("Blob core must begin active and have no parent".into());
                }
                continue;
            }
            let parent = site
                .parent
                .as_ref()
                .ok_or_else(|| format!("{} has no parent", site.id))?;
            let Some(parent_index) = self.sites.iter().position(|other| &other.id == parent) else {
                return Err(format!("{} names missing parent {parent}", site.id));
            };
            if parent_index == index {
                return Err(format!("{} feeds itself", site.id));
            }
            if self.sites[parent_index].role == SiteRole::Surface {
                return Err(format!("surface {} conducts supply to {}", parent, site.id));
            }
            let mut cursor = parent_index;
            let mut seen = HashSet::new();
            while self.sites[cursor].role != SiteRole::Core {
                if !seen.insert(cursor) {
                    return Err(format!("cycle reaches {}", site.id));
                }
                let Some(up) = self.sites[cursor].parent.as_ref() else {
                    return Err(format!("{} does not reach the core", site.id));
                };
                cursor = self
                    .sites
                    .iter()
                    .position(|other| &other.id == up)
                    .ok_or_else(|| {
                        format!("{} names missing parent {up}", self.sites[cursor].id)
                    })?;
            }
            if site.initially_active && !self.sites[parent_index].initially_active {
                return Err(format!("{} begins active without a live parent", site.id));
            }
            if site.door_bridge.is_some()
                && (site.role != SiteRole::Surface || site.initially_active)
            {
                return Err(format!(
                    "{} must be a dormant surface beyond a door",
                    site.id
                ));
            }
        }
        Ok(())
    }

    fn parent_index(&self, index: usize) -> Option<usize> {
        let parent = self.sites[index].parent.as_ref()?;
        self.sites.iter().position(|site| &site.id == parent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SiteStage {
    Dormant,
    Budding {
        left: f32,
    },
    Active,
    /// A mature connection stays conductive while its local attack is off.
    Suppressed {
        left: f32,
    },
    /// An interrupted bud has never conducted supply.
    SuppressedBud {
        left: f32,
    },
    /// A mature connection visibly recovers before acting again.
    Recovering {
        left: f32,
    },
    Withering {
        left: f32,
    },
    Spent,
}

impl SiteStage {
    fn conducts(self) -> bool {
        matches!(
            self,
            Self::Active | Self::Suppressed { .. } | Self::Recovering { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SiteState {
    pub stage: SiteStage,
    /// Time established while living; retained in saves for cosmetic spread.
    #[serde(default)]
    pub established_seconds: f32,
    /// A designated joint/core retains committed structural damage when its
    /// sheath closes. Only an opened sheath can accept the next strike.
    pub rupture: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlobRun {
    pub sites: Vec<SiteState>,
    pub growth_left: f32,
    pub cursor: usize,
    pub resolved: bool,
    pub overrun_left: Option<f32>,
    pub core_attack_left: f32,
    pub core_warned: bool,
    #[serde(default)]
    pub chemical_attempts: u32,
    #[serde(default)]
    pub effective_doses: u32,
    #[serde(default)]
    pub melee_attempts: u32,
    #[serde(default)]
    pub effective_hits: u32,
    #[serde(default)]
    pub core_pulses: u32,
}

impl BlobRun {
    pub fn new(script: &BlobScript) -> Result<Self, String> {
        script.validate()?;
        Ok(Self {
            sites: script
                .sites
                .iter()
                .map(|site| SiteState {
                    stage: if site.initially_active {
                        SiteStage::Active
                    } else {
                        SiteStage::Dormant
                    },
                    rupture: 0,
                    established_seconds: 0.0,
                })
                .collect(),
            growth_left: script.growth_seconds,
            cursor: 0,
            resolved: false,
            overrun_left: None,
            core_attack_left: script.core_attack_seconds,
            core_warned: false,
            chemical_attempts: 0,
            effective_doses: 0,
            melee_attempts: 0,
            effective_hits: 0,
            core_pulses: 0,
        })
    }

    /// A surface can be chemically cleared. A structural joint/core only
    /// opens temporarily; a physical blow is still required to sever it.
    pub fn suppress(&mut self, script: &BlobScript, index: usize) -> bool {
        let Some(site) = script.sites.get(index) else {
            return false;
        };
        let Some(state) = self.sites.get_mut(index) else {
            return false;
        };
        if !matches!(
            state.stage,
            SiteStage::Active
                | SiteStage::Budding { .. }
                | SiteStage::Suppressed { .. }
                | SiteStage::SuppressedBud { .. }
                | SiteStage::Recovering { .. }
        ) {
            return false;
        }
        state.stage = if site.role == SiteRole::Surface {
            SiteStage::Spent
        } else if matches!(
            state.stage,
            SiteStage::Budding { .. } | SiteStage::SuppressedBud { .. }
        ) {
            SiteStage::SuppressedBud {
                left: script.suppression_seconds,
            }
        } else {
            SiteStage::Suppressed {
                left: script.suppression_seconds,
            }
        };
        true
    }

    pub fn strike(&mut self, script: &BlobScript, index: usize) -> bool {
        let Some(site) = script.sites.get(index) else {
            return false;
        };
        if !matches!(
            site.role,
            SiteRole::Core | SiteRole::Joint | SiteRole::Supply
        ) {
            return false;
        }
        let Some(state) = self.sites.get_mut(index) else {
            return false;
        };
        if !matches!(state.stage, SiteStage::Suppressed { .. }) {
            return false;
        }
        state.rupture = state.rupture.saturating_add(1);
        let needed = if site.role == SiteRole::Core {
            script.core_strikes
        } else {
            script.joint_strikes
        };
        if state.rupture >= needed {
            state.stage = SiteStage::Spent;
            if site.role == SiteRole::Core {
                self.resolved = true;
            }
            self.disconnect(script);
        }
        true
    }

    pub fn tick(&mut self, script: &BlobScript, dt: f32) {
        self.tick_with_gates(script, dt, &vec![true; script.sites.len()]);
    }

    pub fn tick_with_gates(&mut self, script: &BlobScript, dt: f32, open: &[bool]) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        for state in &mut self.sites {
            if !matches!(
                state.stage,
                SiteStage::Dormant | SiteStage::Spent | SiteStage::Withering { .. }
            ) {
                state.established_seconds = (state.established_seconds + dt).min(150.0);
            }
            state.stage = match state.stage {
                SiteStage::Budding { left } if left <= dt => SiteStage::Active,
                SiteStage::Budding { left } => SiteStage::Budding { left: left - dt },
                SiteStage::Suppressed { left } if left <= dt => SiteStage::Recovering {
                    left: script.bud_seconds,
                },
                SiteStage::Suppressed { left } => SiteStage::Suppressed { left: left - dt },
                SiteStage::SuppressedBud { left } if left <= dt => SiteStage::Budding {
                    left: script.bud_seconds,
                },
                SiteStage::SuppressedBud { left } => SiteStage::SuppressedBud { left: left - dt },
                SiteStage::Recovering { left } if left <= dt => SiteStage::Active,
                SiteStage::Recovering { left } => SiteStage::Recovering { left: left - dt },
                SiteStage::Withering { left } if left <= dt => SiteStage::Spent,
                SiteStage::Withering { left } => SiteStage::Withering { left: left - dt },
                other => other,
            };
        }
        self.disconnect(script);
        if self.resolved {
            return;
        }
        self.growth_left -= dt;
        if self.growth_left > 0.0 {
            return;
        }
        self.growth_left = script.growth_seconds;
        let len = self.sites.len();
        for offset in 0..len {
            let index = (self.cursor + offset) % len;
            if self.sites[index].stage != SiteStage::Dormant {
                continue;
            }
            if !open.get(index).copied().unwrap_or(false) {
                continue;
            }
            let Some(parent) = script.parent_index(index) else {
                continue;
            };
            if self.sites[parent].stage != SiteStage::Active {
                continue;
            }
            self.sites[index].stage = SiteStage::Budding {
                left: script.bud_seconds,
            };
            self.cursor = (index + 1) % len;
            break;
        }
    }

    fn disconnect(&mut self, script: &BlobScript) {
        for index in 0..self.sites.len() {
            if matches!(
                self.sites[index].stage,
                SiteStage::Spent | SiteStage::Dormant | SiteStage::Withering { .. }
            ) {
                continue;
            }
            let mut cursor = index;
            let mut fed = true;
            while let Some(parent) = script.parent_index(cursor) {
                if !self.sites[parent].stage.conducts() {
                    fed = false;
                    break;
                }
                cursor = parent;
            }
            if !fed {
                self.sites[index].stage = SiteStage::Withering {
                    left: script.wither_seconds,
                };
            }
        }
    }
}

/// Authority-only state. World entities are rebuilt from this after loading.
#[derive(Resource, Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlobProgress {
    pub campaign: Option<CampaignId>,
    pub run: Option<BlobRun>,
    pub announced: bool,
    pub overrun_warned: bool,
    #[serde(default)]
    pub door_warnings: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlobVisualStage {
    Dormant,
    Budding,
    Active,
    Open,
    Recovering,
    Withering,
    Spent,
}

impl From<SiteStage> for BlobVisualStage {
    fn from(stage: SiteStage) -> Self {
        match stage {
            SiteStage::Dormant => Self::Dormant,
            SiteStage::Budding { .. } => Self::Budding,
            SiteStage::Active => Self::Active,
            SiteStage::Suppressed { .. } | SiteStage::SuppressedBud { .. } => Self::Open,
            SiteStage::Recovering { .. } => Self::Recovering,
            SiteStage::Withering { .. } => Self::Withering,
            SiteStage::Spent => Self::Spent,
        }
    }
}

/// The visible, replicated identity and coarse condition of one authored site.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobSite {
    pub campaign: u64,
    pub index: u8,
    pub role: SiteRole,
    pub mount: SiteMount,
    pub stage: BlobVisualStage,
    pub warning: bool,
    /// Coarse public art density, not a per-frame age replication stream.
    pub spread: u8,
}

impl BlobSite {
    fn label(self) -> &'static str {
        match (self.role, self.stage) {
            (_, BlobVisualStage::Dormant | BlobVisualStage::Spent) => "Inert blob residue",
            (_, BlobVisualStage::Budding) => "Budding blob growth — apply Space Cleaner",
            (SiteRole::Surface, _) => "Blob surface — apply Space Cleaner",
            (SiteRole::Core, BlobVisualStage::Open) => "Exposed blob core — strike it now",
            (SiteRole::Joint | SiteRole::Supply, BlobVisualStage::Open) => {
                "Exposed blob joint — strike it now"
            }
            (SiteRole::Core, _) => "Blob core — open with Space Cleaner, then strike",
            _ => "Blob joint — open with Space Cleaner, then strike",
        }
    }
}

/// Sent only by the existing melee validator, after hand, reach, occlusion,
/// capacity to fight, and cooldown have all passed.
#[derive(Message, Clone, Copy, Debug)]
pub struct BlobHit {
    pub target: Entity,
}

fn site_index(site: &BlobSite, campaign: CampaignId, count: usize) -> Option<usize> {
    let index = usize::from(site.index);
    (site.campaign == campaign.0 && index < count).then_some(index)
}

fn inspect_sites(
    mut requests: MessageReader<FromClient<InteractRequested>>,
    campaign: Res<Campaign>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    sites: Query<(&BlobSite, &Transform)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
) {
    for request in requests.read() {
        let Ok((site, at)) = sites.get(request.target) else {
            continue;
        };
        if site.campaign != campaign.id.0 {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((actor, body)) = actors.get(player) else {
            continue;
        };
        if body.0.collapsed {
            continue;
        }
        let from = actor.translation;
        let to = at.translation;
        if !crate::interaction::authority_target_in_reach(from, to, crate::interaction::REACH)
            || solids.iter().any(|(transform, solid)| {
                crate::interaction::authority_segment_blocked(
                    from,
                    to,
                    transform.translation,
                    solid.half_extents,
                )
            })
        {
            continue;
        }
        let description = match (site.role, site.stage) {
            (_, BlobVisualStage::Dormant) => "Dormant tissue. Watch for budding before applying cleaner.",
            (_, BlobVisualStage::Spent | BlobVisualStage::Withering) => "This tissue is inert and no longer feeds the Blob.",
            (SiteRole::Surface, _) => "Surface growth. A full Space Cleaner splash clears it permanently.",
            (_, BlobVisualStage::Open) => "The sheath is open. Strike this structural tissue before it reseals.",
            _ => "Structural tissue. Splash it with Space Cleaner, then strike the opening. Reapply after it closes.",
        };
        radio.push(RadioEntry::new(RadioChannel::Lab, description));
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_chemistry(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    script: Option<Res<Script>>,
    db: Option<Res<ChemDb>>,
    campaign: Res<Campaign>,
    mut progress: ResMut<BlobProgress>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    sites: Query<(&BlobSite, &Transform)>,
    solids: Query<(&Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(db)) = (script, db) else {
        return;
    };
    if campaign.outcome.is_some() {
        return;
    }
    let Some(run) = progress.run.as_mut() else {
        return;
    };
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok((site, at)) = sites.get(target) else {
            continue;
        };
        let Some(index) = site_index(site, campaign.id, run.sites.len()) else {
            continue;
        };
        if matches!(
            run.sites[index].stage,
            SiteStage::Dormant | SiteStage::Spent | SiteStage::Withering { .. }
        ) {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((actor, body)) = actors.get(player) else {
            continue;
        };
        if body.0.collapsed {
            continue;
        }
        let Some(item) = item_in_hand(player, request.hand, &inventory) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        if !matches!(
            kind,
            ContainerKind::Beaker
                | ContainerKind::LargeBeaker
                | ContainerKind::Bottle
                | ContainerKind::SprayBottle
        ) {
            continue;
        }
        let from = actor.translation;
        let to = at.translation;
        if !crate::interaction::authority_target_in_reach(from, to, kind.reach())
            || solids.iter().any(|(transform, solid)| {
                crate::interaction::authority_segment_blocked(
                    from,
                    to,
                    transform.translation,
                    solid.half_extents,
                )
            })
        {
            continue;
        }
        let (dose, _) = container.mutate(&db, |solution| solution.split(kind.application_dose()));
        run.chemical_attempts = run.chemical_attempts.saturating_add(1);
        let reagent = db.reagent(&script.0.treatment);
        let effective = dose.volume_of(reagent).as_f32() * dose.purity_of(reagent);
        if effective >= script.0.treatment_units && run.suppress(&script.0, index) {
            run.effective_doses = run.effective_doses.saturating_add(1);
            radio.push(
                RadioEntry::new(
                    RadioChannel::Lab,
                    format!(
                        "{} opens under Space Cleaner. Strike the exposed tissue before it seals.",
                        script.0.sites[index].id
                    ),
                )
                .positive(),
            );
        } else {
            radio.push(RadioEntry::new(RadioChannel::Lab, "That splash did not open the growth. Use a full dose of Space Cleaner on active tissue."));
        }
    }
}

fn receive_strikes(
    mut hits: MessageReader<BlobHit>,
    script: Option<Res<Script>>,
    campaign: Res<Campaign>,
    mut progress: ResMut<BlobProgress>,
    sites: Query<&BlobSite>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(run)) = (script, progress.run.as_mut()) else {
        return;
    };
    if campaign.outcome.is_some() {
        return;
    }
    for hit in hits.read() {
        let Ok(site) = sites.get(hit.target) else {
            continue;
        };
        let Some(index) = site_index(site, campaign.id, run.sites.len()) else {
            continue;
        };
        run.melee_attempts = run.melee_attempts.saturating_add(1);
        if run.strike(&script.0, index) {
            run.effective_hits = run.effective_hits.saturating_add(1);
            let state = &run.sites[index];
            radio.push(
                RadioEntry::new(
                    RadioChannel::Lab,
                    format!(
                        "{} ruptured: {}/{} strikes.",
                        script.0.sites[index].id,
                        state.rupture,
                        if site.role == SiteRole::Core {
                            script.0.core_strikes
                        } else {
                            script.0.joint_strikes
                        }
                    ),
                )
                .positive(),
            );
        } else if matches!(
            site.role,
            SiteRole::Core | SiteRole::Supply | SiteRole::Joint
        ) && !matches!(
            run.sites[index].stage,
            SiteStage::Spent | SiteStage::Withering { .. }
        ) {
            radio.push(RadioEntry::new(RadioChannel::Lab, "The sheath absorbs the blow. Open it with Space Cleaner, then strike while it is exposed."));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_front(
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    spots: Res<CrisisSpots>,
    mut campaign: ResMut<Campaign>,
    mut progress: ResMut<BlobProgress>,
    mut radio: ResMut<RadioLog>,
    mut chemists: Query<(&Transform, &mut Body, &Chemist)>,
    mut doors: Query<&mut Door>,
    solids: Query<(&Transform, &Solid)>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    mut missing_reported: Local<bool>,
) {
    let Some(script) = script else { return };
    let script = &script.0;
    if script.validate().is_err()
        || script
            .sites
            .iter()
            .any(|site| spots.get(&site.spot).is_none())
    {
        if !*missing_reported {
            error!("blob: invalid graph or missing map spot; encounter suspended");
            *missing_reported = true;
        }
        return;
    }
    if progress.campaign != Some(campaign.id)
        || progress
            .run
            .as_ref()
            .is_none_or(|run| run.sites.len() != script.sites.len())
    {
        progress.campaign = Some(campaign.id);
        progress.run = BlobRun::new(script).ok();
        progress.announced = false;
        progress.overrun_warned = false;
        progress.door_warnings = 0;
    }
    let BlobProgress {
        run,
        announced,
        overrun_warned,
        door_warnings,
        ..
    } = &mut *progress;
    let Some(run) = run.as_mut() else { return };
    if !*announced {
        radio.push(RadioEntry::new(RadioChannel::Engineering, "Biological growth below the east maintenance stair! Mix ammonia and water to make Space Cleaner. Follow it up the stair, splash structural tissue, then strike exposed joints and the core. Watch the Bridge and Medical maintenance doors.").station_wide());
        *announced = true;
    }
    let dt = time.delta_secs().min(0.25).max(0.0);
    let mut open = vec![true; script.sites.len()];
    for (index, site) in script.sites.iter().enumerate() {
        let Some(bridge) = site.door_bridge.as_deref() else {
            continue;
        };
        let Some(parent) = script.parent_index(index) else {
            continue;
        };
        let pressing = run.sites[parent].stage.conducts();
        open[index] = false;
        for mut door in &mut doors {
            if door.bridge_id != bridge {
                continue;
            }
            if pressing && door.disabled_for < 0.25 {
                door.disabled_for = 0.75;
            }
            open[index] = door.open;
            break;
        }
        if pressing && *door_warnings & (1 << index) == 0 {
            let department = match bridge {
                "bridge.maintenance" => "Bridge",
                "medical.maintenance" => "Medical",
                _ => "department",
            };
            radio.push(RadioEntry::new(RadioChannel::Engineering, format!("The Blob is pressing the {department} maintenance airlock. Cut the feeding joint before it gets inside!")).station_wide());
            *door_warnings |= 1 << index;
        }
    }
    run.tick_with_gates(script, dt, &open);
    if campaign.outcome.is_some() {
        return;
    }
    if run.resolved {
        if let Some(arc) = arc {
            crate::arc::finish_with_line(
                &arc.0,
                &mut campaign,
                ArcOutcome::StoppedDirectly,
                &mut radio,
                Some("The Blob core ruptured. The remaining branches are withering."),
            );
        }
        return;
    }
    let threatening = script.sites.iter().enumerate().any(|(index, site)| {
        site.role == SiteRole::Surface
            && matches!(
                run.sites[index].stage,
                SiteStage::Active | SiteStage::Recovering { .. }
            )
    });
    if threatening {
        let left = run.overrun_left.get_or_insert(script.overrun_seconds);
        *left -= dt;
        if !*overrun_warned {
            radio.push(RadioEntry::new(RadioChannel::Bridge, "The Blob has leaked through a maintenance airlock into a department. Clear its interior growth with Space Cleaner before it spreads through occupied rooms!").station_wide());
            *overrun_warned = true;
        }
        if *left <= 0.0 {
            if let Some(arc) = arc {
                crate::arc::finish_with_line(
                    &arc.0,
                    &mut campaign,
                    ArcOutcome::PlotSucceeded,
                    &mut radio,
                    Some(
                        "The Blob has overrun occupied departments from the maintenance passages.",
                    ),
                );
            }
        }
    } else {
        run.overrun_left = None;
        *overrun_warned = false;
    }
    let core = script
        .sites
        .iter()
        .position(|site| site.role == SiteRole::Core);
    let Some(core) = core else { return };
    if !matches!(run.sites[core].stage, SiteStage::Active) {
        run.core_attack_left = script.core_attack_seconds;
        run.core_warned = false;
        return;
    }
    let Some(origin) = spots.get(&script.sites[core].spot) else {
        return;
    };
    let origin = origin.translation;
    let can_reach = |at: Vec3| {
        at.distance(origin) <= 2.2
            && !solids.iter().any(|(transform, solid)| {
                crate::interaction::authority_segment_blocked(
                    origin,
                    at,
                    transform.translation,
                    solid.half_extents,
                )
            })
    };
    if !chemists
        .iter_mut()
        .any(|(at, body, _)| !body.0.collapsed && can_reach(at.translation))
    {
        run.core_attack_left = script.core_attack_seconds;
        run.core_warned = false;
        return;
    }
    run.core_attack_left -= dt;
    if !run.core_warned && run.core_attack_left <= script.core_warning_seconds {
        radio.push(
            RadioEntry::new(
                RadioChannel::Security,
                "The Blob core is convulsing. Back away or open it with Space Cleaner!",
            )
            .station_wide(),
        );
        run.core_warned = true;
    }
    if run.core_attack_left <= 0.0 {
        run.core_pulses = run.core_pulses.saturating_add(1);
        run.core_attack_left = script.core_attack_seconds;
        run.core_warned = false;
        for (at, mut body, chemist) in &mut chemists {
            if !body.0.collapsed && can_reach(at.translation) {
                body.0.apply(chem_sim::Damage::of(
                    chem_sim::DamageKind::Brute,
                    chem_sim::Units::whole(script.core_attack_brute),
                ));
                felt.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: HazardFelt {
                        kind: HazardKind::Assault,
                        strength: 0.9,
                        from: Some(origin),
                    },
                });
                if let Some(sounds) = sounds.as_mut() {
                    sounds.write(EmitWorldSfx::new(Sfx::AssaultImpact, at.translation));
                }
            }
        }
    }
}

fn sync_world(
    mut commands: Commands,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    campaign: Res<Campaign>,
    progress: Res<BlobProgress>,
    mut sites: Query<(Entity, &mut BlobSite, &mut Interactable)>,
) {
    let (Some(script), Some(run)) = (script, progress.run.as_ref()) else {
        return;
    };
    if run.sites.len() != script.0.sites.len() {
        return;
    }
    for (index, def) in script.0.sites.iter().enumerate() {
        let Some(at) = spots.get(&def.spot) else {
            continue;
        };
        let wanted = BlobSite {
            campaign: campaign.id.0,
            index: index as u8,
            role: def.role,
            mount: def.mount,
            stage: run.sites[index].stage.into(),
            warning: def.role == SiteRole::Core && run.core_warned,
            spread: spread_tier(run.sites[index].established_seconds),
        };
        if let Some((_, mut site, mut prompt)) = sites
            .iter_mut()
            .find(|(_, site, _)| site.campaign == wanted.campaign && site.index == wanted.index)
        {
            if *site != wanted {
                *site = wanted;
                prompt.label = wanted.label().into();
            }
            continue;
        }
        commands.spawn((
            wanted,
            Interactable::new(wanted.label()),
            Transform::from_translation(at.translation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
    for (entity, site, _) in &mut sites {
        if site.campaign != campaign.id.0 || usize::from(site.index) >= script.0.sites.len() {
            commands.entity(entity).despawn();
        }
    }
}

#[derive(Component)]
struct BlobDressed;

#[derive(Component)]
struct BlobSceneVisual;

#[derive(Component)]
struct BlobVisualMotion {
    stage: BlobVisualStage,
    age: f32,
    phase: f32,
    base: Transform,
}

#[derive(Clone, Copy)]
struct TraceSegment {
    from: Vec3,
    to: Vec3,
    normal: Vec3,
}

#[derive(Component)]
struct BlobTracePiece {
    pool: bool,
    opacity: f32,
    spread: f32,
    layer: u8,
    start: f32,
    end: f32,
    tangent: Vec3,
    base: Transform,
    stage: BlobVisualStage,
    age: f32,
}

// The same map-space coordinates as lab.map. The route is deliberately
// explicit: a straight line between spots would cut through stair risers,
// empty air, and closed maintenance doors.
fn trace_point(x: f32, y: f32, height: f32) -> Vec3 {
    // Match TrenchBroomConfig::to_bevy_space: map +X is world -Z,
    // map +Y is world -X, and map +Z is world +Y.
    Vec3::new(-y, height, -x) / crate::lab::TB_SCALE
}

fn spread_tier(age: f32) -> u8 {
    if age >= 150.0 {
        3
    } else if age >= 75.0 {
        2
    } else if age >= 30.0 {
        1
    } else {
        0
    }
}

fn spread_extent(tier: u8, layer: u8) -> f32 {
    if tier < layer {
        0.0
    } else {
        [0.35, 0.55, 0.78, 1.0][usize::from(tier.min(3))]
    }
}

fn trace(from: (f32, f32, f32), to: (f32, f32, f32), normal: Vec3) -> TraceSegment {
    TraceSegment {
        from: trace_point(from.0, from.1, from.2),
        to: trace_point(to.0, to.1, to.2),
        normal,
    }
}

fn stair_height(x: f32) -> f32 {
    if x < 60.0 {
        -144.0
    } else if x >= 324.0 {
        0.0
    } else {
        -132.0 + 12.0 * ((x - 60.0) / 22.0).floor()
    }
}

fn stair_trace(start: f32, finish: f32) -> Vec<TraceSegment> {
    let mut path = Vec::new();
    let mut x = start;
    let mut height = stair_height(x);
    while x < finish - 0.001 {
        let edge = if x < 60.0 {
            60.0
        } else if x < 324.0 {
            60.0 + 22.0 * (((x - 60.0) / 22.0).floor() + 1.0)
        } else {
            finish
        };
        let next_x = edge.min(finish);
        path.push(trace(
            (x, 1604.0, height),
            (next_x, 1604.0, height),
            Vec3::Y,
        ));
        x = next_x;
        if x < finish - 0.001 && x >= 60.0 && x <= 324.0 {
            let next_height = stair_height(x);
            if next_height > height {
                path.push(trace(
                    (x, 1604.0, height),
                    (x, 1604.0, next_height),
                    Vec3::Z,
                ));
                height = next_height;
            }
        }
    }
    path
}

fn trace_route(id: &str) -> Vec<TraceSegment> {
    let floor = Vec3::Y;
    let wall = Vec3::Z;
    let ceiling = Vec3::NEG_Y;
    let roof = 120.0 - crate::lab::CEILING_PANEL_DROP * crate::lab::TB_SCALE;
    match id {
        "lower_feed" => vec![trace(
            (-180.0, 1604.0, -144.0),
            (-20.0, 1604.0, -144.0),
            floor,
        )],
        "stair_foot" => stair_trace(-20.0, 90.0),
        "stair_rise" => stair_trace(90.0, 230.0),
        "rim" => stair_trace(230.0, 420.0),
        "north_ceiling" => vec![
            trace((420.0, 1604.0, 0.0), (479.0, 1604.0, 0.0), floor),
            trace((479.0, 1604.0, 0.0), (479.0, 1604.0, roof), wall),
            trace((479.0, 1604.0, roof), (420.0, 1604.0, roof), ceiling),
            trace((420.0, 1604.0, roof), (420.0, 1850.0, roof), ceiling),
        ],
        "north_wall" => vec![
            trace((420.0, 1850.0, roof), (479.0, 1850.0, roof), ceiling),
            trace((479.0, 1850.0, roof), (479.0, 1850.0, 70.0), wall),
            trace((479.0, 1850.0, 70.0), (479.0, 2110.0, 70.0), wall),
        ],
        "bridge_gate" => vec![
            trace((479.0, 2110.0, 70.0), (479.0, 2390.0, 70.0), wall),
            trace((479.0, 2390.0, 70.0), (479.0, 2390.0, 0.0), wall),
            trace((479.0, 2390.0, 0.0), (420.0, 2390.0, 0.0), floor),
        ],
        "bridge_inside" => vec![
            trace((420.0, 2390.0, 0.0), (360.0, 2400.0, 0.0), floor),
            trace((360.0, 2400.0, 0.0), (250.0, 2400.0, 0.0), floor),
        ],
        "south_wall" => vec![
            trace((420.0, 1604.0, 0.0), (479.0, 1604.0, 0.0), floor),
            trace((479.0, 1604.0, 0.0), (479.0, 1604.0, 70.0), wall),
            trace((479.0, 1604.0, 70.0), (479.0, 1350.0, 70.0), wall),
        ],
        "medical_gate" => vec![
            trace((479.0, 1350.0, 70.0), (479.0, 1090.0, 70.0), wall),
            trace((479.0, 1090.0, 70.0), (479.0, 1090.0, 0.0), wall),
            trace((479.0, 1090.0, 0.0), (420.0, 1090.0, 0.0), floor),
        ],
        "medical_inside" => vec![
            trace((420.0, 1090.0, 0.0), (360.0, 1080.0, 0.0), floor),
            trace((360.0, 1080.0, 0.0), (240.0, 1080.0, 0.0), floor),
        ],
        _ => Vec::new(),
    }
}

/// Local infection offshoots wrap the tunnel floor onto both nearby walls.
/// They share their source site's age and fade, without adding combat targets.
fn surrounding_spread(id: &str) -> Vec<TraceSegment> {
    let x = match id {
        "core" => -180.0,
        "lower_feed" => -20.0,
        _ => return Vec::new(),
    };
    vec![
        trace(
            (x - 20.0, 1604.0, -144.0),
            (x - 20.0, 1549.0, -144.0),
            Vec3::Y,
        ),
        trace(
            (x - 20.0, 1549.0, -144.0),
            (x - 20.0, 1549.0, -65.0),
            Vec3::NEG_X,
        ),
        trace(
            (x + 15.0, 1604.0, -144.0),
            (x + 15.0, 1659.0, -144.0),
            Vec3::Y,
        ),
        trace(
            (x + 15.0, 1659.0, -144.0),
            (x + 15.0, 1659.0, -42.0),
            Vec3::X,
        ),
    ]
}

// Visual-only IDs follow the authored site order. BlobSite::index is replicated,
// whereas Script is authority-only, so clients can dress the same trace routes.
const TRACE_SITE_IDS: [&str; 12] = [
    "core",
    "lower_feed",
    "stair_foot",
    "stair_rise",
    "rim",
    "north_ceiling",
    "north_wall",
    "bridge_gate",
    "bridge_inside",
    "south_wall",
    "medical_gate",
    "medical_inside",
];

#[derive(Resource)]
struct BlobVisualAssets {
    core: Handle<WorldAsset>,
    joint: Handle<WorldAsset>,
    surface: Handle<WorldAsset>,
    trace_mesh: Handle<Mesh>,
    trace_materials: [Handle<StandardMaterial>; 4],
    pool_mesh: Handle<Mesh>,
    pool_materials: [Handle<StandardMaterial>; 2],
}

fn load_blob_visuals(
    mut commands: Commands,
    assets: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let scene = |name: &str| {
        assets.load(GltfAssetLabel::Scene(0).from_asset(format!("3dassets/glb/{name}.glb")))
    };
    commands.insert_resource(BlobVisualAssets {
        core: scene("blob_core"),
        joint: scene("blob_joint"),
        surface: scene("blob_surface"),
        trace_mesh: meshes.add(Rectangle::new(1.0, 1.6)),
        trace_materials: std::array::from_fn(|index| {
            let path = if index == 0 {
                "textures/blob_feeding_trace.png".to_owned()
            } else {
                format!("textures/blob_feeding_trace_{index}.png")
            };
            materials.add(StandardMaterial {
                base_color_texture: Some(assets.load(path)),
                alpha_mode: AlphaMode::Blend,
                double_sided: true,
                perceptual_roughness: 0.92,
                ..default()
            })
        }),
        pool_mesh: meshes.add(Rectangle::new(2.2, 2.2)),
        pool_materials: std::array::from_fn(|index| {
            let path = if index == 0 {
                "textures/blob_goo_pool.png"
            } else {
                "textures/blob_goo_pool_1.png"
            };
            materials.add(StandardMaterial {
                base_color_texture: Some(assets.load(path)),
                alpha_mode: AlphaMode::Blend,
                double_sided: true,
                perceptual_roughness: 0.92,
                ..default()
            })
        }),
    });
}

fn dress_sites(
    mut commands: Commands,
    assets: Option<Res<BlobVisualAssets>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    added: Query<(Entity, &BlobSite, &Transform), Without<BlobDressed>>,
    changed: Query<(&BlobSite, &Children), Changed<BlobSite>>,
    mut scenes: Query<&mut Visibility, With<BlobSceneVisual>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, site, root) in &added {
        let Some(id) = TRACE_SITE_IDS.get(usize::from(site.index)) else {
            continue;
        };
        // Keep fading local to this colony. Shared source materials must never
        // make a healthy branch disappear when a different branch is severed.
        let trace_materials = assets.trace_materials.clone().map(|handle| {
            let material = materials.get(&handle).expect("Blob trace material").clone();
            materials.add(material)
        });
        let pool_materials = assets.pool_materials.clone().map(|handle| {
            let material = materials.get(&handle).expect("Blob pool material").clone();
            materials.add(material)
        });
        commands.entity(entity).insert(BlobDressed);
        let scene = match site.role {
            SiteRole::Core => assets.core.clone(),
            SiteRole::Supply | SiteRole::Joint => assets.joint.clone(),
            SiteRole::Surface => assets.surface.clone(),
        };
        let scene_transform = match site.mount {
            SiteMount::Floor => Transform::from_xyz(0.0, -1.0, 0.0),
            SiteMount::Wall => {
                Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
                    .with_translation(Vec3::NEG_Z * 0.225)
            }
            SiteMount::Ceiling => {
                Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::PI))
                    .with_translation(Vec3::Y * (0.25 - crate::lab::CEILING_PANEL_DROP))
            }
        };
        commands.spawn((
            BlobSceneVisual,
            WorldAssetRoot(scene),
            scene_transform,
            BlobVisualMotion {
                stage: site.stage,
                age: 0.0,
                phase: f32::from(site.index) * 0.87,
                base: scene_transform,
            },
            if site.stage == BlobVisualStage::Dormant || site.stage == BlobVisualStage::Spent {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            },
            ChildOf(entity),
        ));
        // Pools are pixel art on the station surface, not extra 3D masses.
        // Stair nodes use the tread/riser mats; a broad horizontal pool there
        // would clip through the neighbouring steps.
        if !matches!(*id, "stair_foot" | "stair_rise") {
            let normal = scene_transform.rotation * Vec3::Y;
            let base = Transform::from_translation(scene_transform.translation + normal * 0.008)
                .with_rotation(
                    scene_transform.rotation * Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                );
            commands.spawn((
                BlobTracePiece {
                    pool: true,
                    spread: spread_extent(site.spread, 0),
                    layer: 0,
                    opacity: if matches!(
                        site.stage,
                        BlobVisualStage::Dormant | BlobVisualStage::Spent
                    ) {
                        0.0
                    } else {
                        1.0
                    },
                    start: 0.0,
                    end: 1.0,
                    tangent: Vec3::ZERO,
                    base,
                    stage: site.stage,
                    age: 0.0,
                },
                Mesh3d(assets.pool_mesh.clone()),
                MeshMaterial3d(pool_materials[usize::from(site.index) % 2].clone()),
                base,
                Visibility::Hidden,
                ChildOf(entity),
            ));
        }
        let route: Vec<_> = trace_route(id)
            .into_iter()
            .map(|part| (part, 0))
            .chain(surrounding_spread(id).into_iter().map(|part| {
                let layer = if part.normal == Vec3::Y { 1 } else { 2 };
                (part, layer)
            }))
            .collect();
        let total: f32 = route
            .iter()
            .map(|(part, _)| part.from.distance(part.to))
            .sum();
        let mut walked = 0.0;
        for (segment, (part, layer)) in route.into_iter().enumerate() {
            let distance = part.from.distance(part.to);
            if distance < 0.001 || total < 0.001 {
                continue;
            }
            // Populate a territory around the route, not a ribbon on its
            // centreline. Overlapping pools alternate across the corridor,
            // with smaller branching offshoots on the other side. Short stair
            // faces clip the along dimension so paint never floats over steps.
            let count = (distance / 0.72).ceil().max(1.0) as usize;
            let cell = distance / count as f32;
            let tangent = (part.to - part.from).normalize();
            let side = part.normal.cross(tangent).normalize();
            let rotation = Quat::from_mat3(&Mat3::from_cols(tangent, side, part.normal));
            for tile in 0..count {
                let variant = usize::from(site.index) * 17 + segment * 11 + tile * 13;
                let length = (cell * 1.8).min(1.55).min(distance);
                let width = [1.15, 1.45, 1.8, 1.3][variant % 4];
                let lateral = [-0.65_f32, 0.55, -0.15, 0.65, -0.4][variant % 5]
                    .clamp(-1.32 + width * 0.5, 1.32 - width * 0.5);
                for offshoot in [false, true] {
                    if offshoot && tile % 2 == 1 {
                        continue;
                    }
                    let (length, width, lateral) = if offshoot {
                        (
                            length * 0.8,
                            0.64,
                            if lateral >= 0.0 { -0.97 } else { 0.97 },
                        )
                    } else {
                        (length, width, lateral)
                    };
                    let along = ((tile as f32 + if offshoot { 0.75 } else { 0.5 }) * cell)
                        .clamp(length * 0.5, distance - length * 0.5);
                    let base = Transform::from_translation(
                        part.from + tangent * along + side * lateral + part.normal * 0.006
                            - root.translation,
                    )
                    .with_rotation(
                        rotation
                            * Quat::from_rotation_z(if variant % 2 == 0 {
                                0.0
                            } else {
                                std::f32::consts::PI
                            }),
                    )
                    .with_scale(if offshoot {
                        Vec3::new(length, width / 1.6, 1.0)
                    } else {
                        Vec3::new(length / 2.2, width / 2.2, 1.0)
                    });
                    commands.spawn((
                        BlobTracePiece {
                            pool: true,
                            spread: spread_extent(site.spread, layer),
                            layer,
                            opacity: if matches!(
                                site.stage,
                                BlobVisualStage::Dormant | BlobVisualStage::Spent
                            ) {
                                0.0
                            } else {
                                1.0
                            },
                            start: (walked + distance * tile as f32 / count as f32) / total,
                            end: (walked + distance * (tile + 1) as f32 / count as f32) / total,
                            tangent: Vec3::ZERO,
                            base,
                            stage: site.stage,
                            age: 0.0,
                        },
                        Mesh3d(if offshoot {
                            assets.trace_mesh.clone()
                        } else {
                            assets.pool_mesh.clone()
                        }),
                        MeshMaterial3d(if offshoot {
                            trace_materials[variant % 4].clone()
                        } else {
                            pool_materials[variant % 2].clone()
                        }),
                        base,
                        if matches!(
                            site.stage,
                            BlobVisualStage::Dormant | BlobVisualStage::Spent
                        ) {
                            Visibility::Hidden
                        } else {
                            Visibility::Inherited
                        },
                        ChildOf(entity),
                    ));
                }
            }
            walked += distance;
        }
    }
    for (site, children) in &changed {
        for child in children.iter() {
            if let Ok(mut visibility) = scenes.get_mut(child) {
                *visibility = if site.stage == BlobVisualStage::Dormant
                    || site.stage == BlobVisualStage::Spent
                {
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                };
            }
        }
    }
}

fn animate_trace_pieces(
    time: Res<Time>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    sites: Query<&BlobSite>,
    mut pieces: Query<(
        &ChildOf,
        &mut Transform,
        &mut Visibility,
        &mut BlobTracePiece,
        &MeshMaterial3d<StandardMaterial>,
    )>,
) {
    let dt = time.delta_secs().min(0.1);
    for (parent, mut transform, mut visibility, mut piece, material) in &mut pieces {
        let Ok(site) = sites.get(parent.parent()) else {
            continue;
        };
        if piece.stage != site.stage {
            piece.stage = site.stage;
            piece.age = 0.0;
        } else {
            piece.age += dt;
        }
        let dying = matches!(
            site.stage,
            BlobVisualStage::Withering | BlobVisualStage::Spent
        );
        piece.opacity = if dying {
            (piece.opacity - dt / 8.0).max(0.0)
        } else if site.stage == BlobVisualStage::Dormant {
            0.0
        } else {
            1.0
        };
        if let Some(mut material) = materials.get_mut(&material.0) {
            material.base_color.set_alpha(piece.opacity);
        }
        if dying {
            // Leave its footprint in place while opacity falls. Spent may
            // arrive immediately for the core, or after Withering for a child;
            // neither transition resets opacity or snaps the decal away.
            *visibility = if piece.opacity > 0.001 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            continue;
        }
        let revealed = match site.stage {
            BlobVisualStage::Dormant | BlobVisualStage::Spent => 0.0,
            BlobVisualStage::Budding => (piece.age / 5.0).clamp(0.0, 1.0),
            _ => 1.0,
        };
        let fraction = ((revealed - piece.start) / (piece.end - piece.start)).clamp(0.0, 1.0);
        let target_spread = spread_extent(site.spread, piece.layer);
        piece.spread += (target_spread - piece.spread) * (dt * 0.8).min(1.0);
        *visibility = if fraction < 0.01 || piece.spread < 0.005 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        *transform = piece.base;
        transform.translation -= piece.tangent * (piece.base.scale.x * (1.0 - fraction) * 0.5);
        transform.scale.x *= fraction * piece.spread;
        transform.scale.y *= piece.spread;
        if piece.pool {
            transform.scale.y *= fraction;
        } else if site.stage == BlobVisualStage::Budding {
            // New tissue fans out sideways as the feeding front advances.
            transform.scale.y *= 0.25 + 0.75 * fraction;
        }
        if site.stage == BlobVisualStage::Open {
            transform.scale.y *= 0.70;
        }
    }
}

/// Client-side tissue motion only. The parent BlobSite remains the stationary,
/// replicated authority target for interaction, chemistry, and melee validation.
fn animate_sites(
    time: Res<Time>,
    sites: Query<&BlobSite>,
    mut visuals: Query<(&ChildOf, &mut Transform, &mut BlobVisualMotion), With<BlobSceneVisual>>,
) {
    let dt = time.delta_secs().min(0.1);
    for (parent, mut transform, mut motion) in &mut visuals {
        let Ok(site) = sites.get(parent.parent()) else {
            continue;
        };
        if motion.stage != site.stage {
            motion.stage = site.stage;
            motion.age = 0.0;
        } else {
            motion.age += dt;
        }
        let t = motion.age;
        let phase = motion.phase;
        let beat = if site.warning && site.role == SiteRole::Core {
            // An attack warning has a rapid double beat before the core lashes.
            0.5 + 0.5 * (t * 18.0 + phase).sin()
        } else {
            0.5 + 0.5 * (t * 4.2 + phase).sin()
        };
        let growth = match site.stage {
            BlobVisualStage::Dormant | BlobVisualStage::Spent => 0.05,
            BlobVisualStage::Budding => {
                let progress = (t / 5.0).clamp(0.0, 1.0);
                0.16 + 0.84 * progress * progress * (3.0 - 2.0 * progress)
            }
            BlobVisualStage::Open => 0.69,
            BlobVisualStage::Recovering => (0.69 + 0.31 * (t / 5.0)).min(1.0),
            BlobVisualStage::Withering => (1.0 - 0.85 * (t / 8.0)).max(0.15),
            BlobVisualStage::Active => 1.0,
        };
        let (breath, sway) = match site.role {
            SiteRole::Core => (0.10 * beat, 0.012),
            SiteRole::Supply => (0.07 * beat, 0.018),
            SiteRole::Joint => (0.055 * beat, 0.026),
            SiteRole::Surface => (0.035 * beat, 0.009),
        };
        let normal = motion.base.rotation * Vec3::Y;
        transform.translation = motion.base.translation + normal * (0.018 * beat * growth);
        transform.rotation =
            motion.base.rotation * Quat::from_rotation_y(sway * (t * 2.3 + phase).sin());
        transform.scale = Vec3::new(
            growth * (1.0 + breath * 0.5),
            growth * (1.0 + breath),
            growth * (1.0 - breath * 0.28),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script() -> BlobScript {
        ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap()
    }

    #[test]
    fn authored_front_is_a_finite_connected_tree_with_nonconducting_surface_leaves() {
        script().validate().unwrap();
    }

    #[test]
    fn infestation_ages_while_established_survives_reload_and_stops_when_cut() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        run.tick(&script, 31.0);
        assert_eq!(spread_tier(run.sites[0].established_seconds), 1);
        assert_eq!(
            run.sites[2].established_seconds, 0.0,
            "a newly placed bud starts young"
        );
        let loaded: BlobRun = ron::from_str(&ron::to_string(&run).unwrap()).unwrap();
        assert_eq!(loaded.sites[0].established_seconds, 31.0);
        run.tick(&script, 120.0);
        assert_eq!(spread_tier(run.sites[0].established_seconds), 3);
        run.suppress(&script, 0);
        for _ in 0..script.core_strikes {
            run.strike(&script, 0);
        }
        let ages: Vec<_> = run
            .sites
            .iter()
            .map(|site| site.established_seconds)
            .collect();
        run.tick(&script, 10.0);
        assert_eq!(
            ages,
            run.sites
                .iter()
                .map(|site| site.established_seconds)
                .collect::<Vec<_>>()
        );
        let legacy: SiteState = ron::from_str("(stage:Active,rupture:0)").unwrap();
        assert_eq!(legacy.established_seconds, 0.0);
    }

    #[test]
    fn painted_infestation_fades_in_place_through_withering_and_spent() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<Assets<StandardMaterial>>()
            .add_systems(Update, animate_trace_pieces);
        let mut fixtures = Vec::new();
        for index in 0..3 {
            let parent = app
                .world_mut()
                .spawn(BlobSite {
                    campaign: 1,
                    index,
                    role: SiteRole::Core,
                    mount: SiteMount::Floor,
                    stage: BlobVisualStage::Active,
                    warning: false,
                    spread: 3,
                })
                .id();
            let material = app
                .world_mut()
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    alpha_mode: AlphaMode::Blend,
                    ..default()
                });
            let piece = app
                .world_mut()
                .spawn((
                    ChildOf(parent),
                    Transform::default(),
                    Visibility::Inherited,
                    MeshMaterial3d(material.clone()),
                    BlobTracePiece {
                        pool: true,
                        opacity: 1.0,
                        spread: 1.0,
                        layer: 0,
                        start: 0.0,
                        end: 1.0,
                        tangent: Vec3::ZERO,
                        base: Transform::default(),
                        stage: BlobVisualStage::Active,
                        age: 0.0,
                    },
                ))
                .id();
            fixtures.push((parent, piece, material));
        }
        let tick = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            app.update();
        };
        tick(&mut app);
        app.world_mut()
            .get_mut::<BlobSite>(fixtures[0].0)
            .unwrap()
            .stage = BlobVisualStage::Withering;
        app.world_mut()
            .get_mut::<BlobSite>(fixtures[1].0)
            .unwrap()
            .stage = BlobVisualStage::Spent;
        for _ in 0..40 {
            tick(&mut app);
        }
        for (_, piece, material) in &fixtures[..2] {
            let alpha = app
                .world()
                .resource::<Assets<StandardMaterial>>()
                .get(material)
                .unwrap()
                .base_color
                .alpha();
            assert!(
                (alpha - 0.5).abs() < 0.002,
                "dead tissue must still be halfway visible"
            );
            assert_eq!(
                app.world().get::<Transform>(*piece).unwrap().scale,
                Vec3::ONE,
                "dying pools fade in place rather than shrinking away"
            );
        }
        app.world_mut()
            .get_mut::<BlobSite>(fixtures[0].0)
            .unwrap()
            .stage = BlobVisualStage::Spent;
        tick(&mut app);
        assert!(
            app.world()
                .get::<BlobTracePiece>(fixtures[0].1)
                .unwrap()
                .opacity
                > 0.48,
            "Withering -> Spent must not snap the paint away or restart its fade"
        );
        for _ in 0..40 {
            tick(&mut app);
        }
        for (_, piece, _) in &fixtures[..2] {
            assert_eq!(
                *app.world().get::<Visibility>(*piece).unwrap(),
                Visibility::Hidden
            );
        }
        assert_eq!(
            app.world()
                .resource::<Assets<StandardMaterial>>()
                .get(&fixtures[2].2)
                .unwrap()
                .base_color
                .alpha(),
            1.0,
            "healthy tissue retains its own material opacity"
        );
    }

    #[test]
    fn painted_routes_follow_every_authored_edge_without_gaps() {
        let script = script();
        assert_eq!(script.sites.len(), TRACE_SITE_IDS.len());
        for (index, site) in script.sites.iter().enumerate() {
            assert_eq!(site.id, TRACE_SITE_IDS[index]);
            let route = trace_route(&site.id);
            if site.parent.is_some() {
                assert!(!route.is_empty(), "{} has no painted connection", site.id);
            }
            for pair in route.windows(2) {
                assert!(
                    pair[0].to.distance(pair[1].from) < 0.001,
                    "{} has a gap in its painted connection",
                    site.id
                );
            }
        }
        for (parent, child) in [
            ("lower_feed", "stair_foot"),
            ("stair_foot", "stair_rise"),
            ("stair_rise", "rim"),
            ("rim", "north_ceiling"),
            ("north_ceiling", "north_wall"),
            ("north_wall", "bridge_gate"),
            ("bridge_gate", "bridge_inside"),
            ("rim", "south_wall"),
            ("south_wall", "medical_gate"),
            ("medical_gate", "medical_inside"),
        ] {
            let a = trace_route(parent);
            let b = trace_route(child);
            assert!(
                a.last().unwrap().to.distance(b.first().unwrap().from) < 0.001,
                "{parent} and {child} do not meet"
            );
        }
    }

    #[cfg(feature = "trenchbroom")]
    #[test]
    fn painted_routes_land_on_the_loaded_maps_sites_and_face_their_surfaces() {
        use bevy_trenchbroom::prelude::TrenchBroomConfig;
        let config = TrenchBroomConfig::new("blob-route-test").scale(crate::lab::TB_SCALE);
        let source = include_bytes!("../../assets/maps/lab.map");
        let map = quake_map::parse(&mut source.as_slice()).unwrap();
        let script = script();
        let root = |index: usize| {
            let spot = &script.sites[index].spot;
            let entity = map
                .entities
                .iter()
                .find(|entity| {
                    entity.edict.iter().any(|(key, value)| {
                        key.to_string_lossy() == "id" && value.to_string_lossy() == *spot
                    })
                })
                .unwrap();
            let origin = entity
                .edict
                .iter()
                .find(|(key, _)| key.to_string_lossy() == "origin")
                .unwrap()
                .1
                .to_string_lossy();
            let xyz: Vec<f32> = origin
                .split_whitespace()
                .map(|n| n.parse().unwrap())
                .collect();
            // Use the actual loader conversion, independent of trace_point.
            config.to_bevy_space(Vec3::new(xyz[0], xyz[1], xyz[2]))
        };
        let anchor = |index: usize| {
            root(index)
                + match script.sites[index].mount {
                    SiteMount::Floor => Vec3::NEG_Y,
                    SiteMount::Wall => Vec3::NEG_Z * 0.225,
                    SiteMount::Ceiling => Vec3::Y * (0.25 - crate::lab::CEILING_PANEL_DROP),
                }
        };
        for (index, site) in script.sites.iter().enumerate().skip(1) {
            let route = trace_route(&site.id);
            let parent = script.parent_index(index).unwrap();
            assert!(
                route.first().unwrap().from.distance(anchor(parent)) < 0.001,
                "{} trace starts away from its loaded parent",
                site.id
            );
            assert!(
                route.last().unwrap().to.distance(anchor(index)) < 0.001,
                "{} trace ends away from its loaded site",
                site.id
            );
            for segment in route.into_iter().chain(surrounding_spread(&site.id)) {
                let tangent = (segment.to - segment.from).normalize();
                assert!(
                    tangent.dot(segment.normal).abs() < 0.001,
                    "{} trace is not parallel to its surface",
                    site.id
                );
                assert!(
                    segment.normal == Vec3::Y
                        || segment.normal == Vec3::NEG_Y
                        || segment.normal == Vec3::Z
                        || segment.normal == Vec3::X
                        || segment.normal == Vec3::NEG_X
                );
                // A connected route can still be buried in a ceiling slab.
                // Match each segment against an actual rendered brush face.
                let middle = (segment.from + segment.to) * 0.5;
                let on_surface = map.entities[0].brushes.iter().any(|brush| {
                    let mut low = Vec3::splat(f32::INFINITY);
                    let mut high = Vec3::splat(f32::NEG_INFINITY);
                    for face in brush {
                        for point in face.half_space {
                            let point = config.to_bevy_space(Vec3::new(
                                point[0] as f32,
                                point[1] as f32,
                                point[2] as f32,
                            ));
                            low = low.min(point);
                            high = high.max(point);
                        }
                    }
                    if brush
                        .iter()
                        .all(|face| face.texture.to_string_lossy() == "ceiling")
                    {
                        low.y -= crate::lab::CEILING_PANEL_DROP;
                    }
                    let plane_distance = if segment.normal == Vec3::Y {
                        middle.y - high.y
                    } else if segment.normal == Vec3::NEG_Y {
                        low.y - middle.y
                    } else if segment.normal == Vec3::Z {
                        middle.z - high.z
                    } else if segment.normal == Vec3::X {
                        middle.x - high.x
                    } else {
                        low.x - middle.x
                    };
                    plane_distance >= -0.001
                        && plane_distance <= 0.03
                        && middle.cmpge(low - Vec3::splat(0.03)).all()
                        && middle.cmple(high + Vec3::splat(0.03)).all()
                });
                assert!(
                    on_surface,
                    "{} trace floats away from rendered geometry at {middle:?}",
                    site.id
                );
            }
        }
    }

    #[test]
    fn maintenance_route_climbs_the_stair_and_crosses_two_real_airlocks() {
        let script = script();
        let map = include_str!("../../assets/maps/lab.map");
        let at = |spot: &str| {
            let marker = format!("\"id\" \"{spot}\"");
            let before = map
                .split(&marker)
                .next()
                .filter(|_| map.contains(&marker))
                .unwrap();
            let origin = before
                .lines()
                .rev()
                .find(|line| line.starts_with("\"origin\""))
                .unwrap();
            let values: Vec<f32> = origin
                .split('"')
                .nth(3)
                .unwrap()
                .split_whitespace()
                .map(|part| part.parse().unwrap())
                .collect();
            assert_eq!(values.len(), 3);
            (values[0], values[1], values[2])
        };
        let (x, z, height) = at("blob.core");
        assert!((-1256.0..=60.0).contains(&x) && (1548.0..=1660.0).contains(&z));
        assert!(
            height < -80.0,
            "core must begin on the lower maintenance deck"
        );
        assert_eq!(at("blob.stair_foot").2, -80.0);
        assert_eq!(at("blob.stair_rise").2, -8.0);
        assert_eq!(
            script
                .sites
                .iter()
                .filter(|site| site.mount == SiteMount::Ceiling)
                .count(),
            1
        );
        assert_eq!(
            script
                .sites
                .iter()
                .filter(|site| site.mount == SiteMount::Wall)
                .count(),
            2
        );
        for site in &script.sites {
            let (x, y, height) = at(&site.spot);
            if let Some(parent) = script
                .sites
                .iter()
                .find(|other| Some(&other.id) == site.parent.as_ref())
            {
                let (px, py, ph) = at(&parent.spot);
                let distance = ((x - px).powi(2) + (y - py).powi(2) + (height - ph).powi(2)).sqrt();
                assert!(
                    distance <= 300.0,
                    "{} -> {} jumps across unconnected space",
                    parent.id,
                    site.id
                );
            }
            if let Some(bridge) = site.door_bridge.as_deref() {
                let (door_x, door_z) = match bridge {
                    "bridge.maintenance" => (360.0, 2400.0),
                    "medical.maintenance" => (360.0, 1080.0),
                    other => panic!("unexpected Blob door {other}"),
                };
                let parent = &script.sites[script
                    .parent_index(script.sites.iter().position(|s| s.id == site.id).unwrap())
                    .unwrap()];
                let (px, pz, _) = at(&parent.spot);
                assert!(
                    x < door_x
                        && px > door_x
                        && (y - door_z).abs() < 80.0
                        && (pz - door_z).abs() < 80.0,
                    "{} does not cross the authored airlock",
                    site.id
                );
                assert!(map.contains(&format!("\"bridge_id\" \"{bridge}\"")));
            }
        }
    }

    #[test]
    fn suppressant_alone_cannot_sever_but_opened_joint_strikes_disconnect_a_branch() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let joint = script
            .sites
            .iter()
            .position(|site| site.id == "lower_feed")
            .unwrap();
        let child = script
            .sites
            .iter()
            .position(|site| site.id == "stair_foot")
            .unwrap();
        run.sites[child].stage = SiteStage::Active;
        assert!(!run.strike(&script, joint));
        assert!(run.suppress(&script, joint));
        assert!(run.sites[child].stage.conducts());
        assert!(run.strike(&script, joint));
        assert_eq!(run.sites[joint].rupture, 1);
        run.tick(&script, script.suppression_seconds);
        assert!(
            run.sites[child].stage.conducts(),
            "mature connection still feeds its child while recovering"
        );
        assert!(!run.strike(&script, joint));
        assert!(run.suppress(&script, joint));
        assert!(run.strike(&script, joint));
        assert_eq!(run.sites[joint].stage, SiteStage::Spent);
        assert!(matches!(
            run.sites[child].stage,
            SiteStage::Withering { .. }
        ));
        run.tick(&script, script.wither_seconds);
        assert_eq!(run.sites[child].stage, SiteStage::Spent);
    }

    #[test]
    fn surface_cleanup_does_not_disconnect_its_structural_parent() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let leaf = script
            .sites
            .iter()
            .position(|site| site.id == "bridge_inside")
            .unwrap();
        let joint = script
            .sites
            .iter()
            .position(|site| site.id == "bridge_gate")
            .unwrap();
        run.sites[joint].stage = SiteStage::Active;
        run.sites[leaf].stage = SiteStage::Active;
        assert!(run.suppress(&script, leaf));
        assert_eq!(run.sites[leaf].stage, SiteStage::Spent);
        assert_eq!(run.sites[joint].stage, SiteStage::Active);
    }

    #[test]
    fn interior_growth_waits_for_the_real_airlock_to_open() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let inside = script
            .sites
            .iter()
            .position(|site| site.id == "bridge_inside")
            .unwrap();
        for (index, site) in run.sites.iter_mut().enumerate() {
            if index != inside {
                site.stage = SiteStage::Active;
            }
        }
        let mut gates = vec![true; script.sites.len()];
        gates[inside] = false;
        run.tick_with_gates(&script, script.growth_seconds, &gates);
        assert_eq!(run.sites[inside].stage, SiteStage::Dormant);
        gates[inside] = true;
        run.tick_with_gates(&script, script.growth_seconds, &gates);
        assert!(matches!(run.sites[inside].stage, SiteStage::Budding { .. }));
    }

    #[test]
    fn growth_telegraphs_one_dormant_site_and_never_uses_a_cut_parent() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let west_joint = script
            .sites
            .iter()
            .position(|site| site.id == "north_wall")
            .unwrap();
        let west_tip = script
            .sites
            .iter()
            .position(|site| site.id == "bridge_gate")
            .unwrap();
        for id in [
            "stair_foot",
            "stair_rise",
            "rim",
            "north_ceiling",
            "north_wall",
        ] {
            let index = script.sites.iter().position(|site| site.id == id).unwrap();
            run.sites[index].stage = SiteStage::Active;
        }
        run.suppress(&script, west_joint);
        for _ in 0..script.joint_strikes {
            run.strike(&script, west_joint);
        }
        run.tick(&script, script.growth_seconds);
        assert_eq!(run.sites[west_tip].stage, SiteStage::Dormant);
        assert_eq!(
            run.sites
                .iter()
                .filter(|site| matches!(site.stage, SiteStage::Budding { .. }))
                .count(),
            1
        );
        run.tick(&script, script.bud_seconds);
        assert_eq!(run.sites[west_tip].stage, SiteStage::Dormant);
    }

    #[test]
    fn core_requires_both_opening_and_committed_strikes() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let core = script
            .sites
            .iter()
            .position(|site| site.role == SiteRole::Core)
            .unwrap();
        assert!(!run.strike(&script, core));
        assert!(run.suppress(&script, core));
        assert!(!run.resolved);
        for _ in 0..script.core_strikes {
            assert!(run.strike(&script, core));
        }
        assert!(run.resolved);
        assert!(run.sites.iter().skip(1).all(|site| matches!(
            site.stage,
            SiteStage::Withering { .. } | SiteStage::Spent | SiteStage::Dormant
        )));
        run.tick(&script, script.wither_seconds);
        assert!(run
            .sites
            .iter()
            .all(|site| matches!(site.stage, SiteStage::Spent | SiteStage::Dormant)));
    }

    #[test]
    fn save_round_trip_keeps_damage_and_growth_cursor() {
        let script = script();
        let mut run = BlobRun::new(&script).unwrap();
        let joint = script
            .sites
            .iter()
            .position(|site| site.id == "lower_feed")
            .unwrap();
        run.suppress(&script, joint);
        run.strike(&script, joint);
        run.tick(&script, 2.0);
        let saved = ron::to_string(&run).unwrap();
        assert_eq!(ron::from_str::<BlobRun>(&saved).unwrap(), run);
    }
}
