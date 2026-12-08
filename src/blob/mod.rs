//! Finite, connected Blob territory with an authority-owned run, replicated
//! world sites, chemistry openings, and validated melee rupture.

use std::collections::{HashMap, HashSet};

use bevy::ecs::entity::MapEntities;
use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Solution, WorldEffect};
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::chem_world::ChemicalPuddle;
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
        .add_message::<crate::hazards::ReactionImpact>()
        .add_mapped_server_message::<BlobReaction>(Channel::Ordered)
        .add_systems(
            Update,
            (
                (
                    inspect_sites,
                    apply_chemistry,
                    receive_strikes,
                    expose_to_world,
                    drive_front,
                    report_sightings,
                    sync_world,
                    play_reaction_sounds,
                )
                    .chain()
                    .run_if(crate::net::is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(blob_active),
                apply_infestation
                    .run_if(crate::net::is_authority)
                    .run_if(resource_exists::<MapReady>),
                (
                    dress_sites,
                    receive_reactions,
                    animate_sites,
                    animate_trace_pieces,
                    animate_rupture_marks,
                    animate_sear_marks,
                    animate_warning_cue,
                )
                    .chain(),
            )
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

fn blob_active(campaign: Option<Res<Campaign>>) -> bool {
    campaign.is_some_and(|campaign| blob_arc(&campaign).is_some())
}

/// The Blob arc on the roster, when this module runs it.
fn blob_arc(campaign: &Campaign) -> Option<&crate::arc::CampaignArc> {
    campaign.module_arc(AntagId::Blob)
}

pub(crate) type Script = threat::Authored<BlobScript>;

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
    /// A child on the far side of this actual door may bud only while the
    /// door is open; its parent presses the leaves apart.
    pub door_bridge: Option<String>,
    /// The department this site is growing inside (a role name,
    /// `orders::Department::from_role`). A department's share of live sites
    /// is how badly it is affected. The foothold is the one behind the
    /// department's door; the rest grow from it across the room.
    #[serde(default)]
    pub infests: Option<String>,
    pub initially_active: bool,
    /// Wall and ceiling sites: which way the wall they grow on faces, in
    /// degrees about +Y (0 faces world +Z). A ceiling site hugs that wall so
    /// its trail can climb it.
    #[serde(default)]
    pub facing: f32,
}

impl SiteDef {
    fn placed(&self, at: Vec3) -> Transform {
        Transform::from_translation(at)
            .with_rotation(Quat::from_rotation_y(self.facing.to_radians()))
    }
}

#[derive(Asset, TypePath, Clone, Debug, Deserialize)]
pub struct BlobScript {
    pub sites: Vec<SiteDef>,
    pub treatment: String,
    pub treatment_units: f32,
    /// One stability hit per fully covered department per this many seconds.
    pub infestation_drain_seconds: f32,
    /// How often crew beside live growth in a department may be hurt by it.
    pub infestation_injury_seconds: f32,
    pub infestation_injury_toxin: i32,
    pub core_attack_seconds: f32,
    pub core_warning_seconds: f32,
    pub core_attack_brute: i32,
    pub growth_seconds: f32,
    pub bud_seconds: f32,
    pub suppression_seconds: f32,
    pub wither_seconds: f32,
    pub joint_strikes: u8,
    pub core_strikes: u8,
    /// How corrosion, fire, heat and blasts convert into strike-equivalent
    /// damage. Older scripts without it get the defaults.
    #[serde(default)]
    pub damage: DamageTuning,
}

/// Every non-melee route to destroying tissue, in strike-equivalent points:
/// one accepted exposed punch is one point, and the existing strike
/// requirements stay the destruction thresholds.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub struct DamageTuning {
    /// Corrode strength x purity x units for one point.
    pub corrosion_per_point: f32,
    /// Points per second per unit of fire intensity.
    pub fire_points_per_second: f32,
    /// Blast and reaction-heat damage units for one point.
    pub impact_per_point: f32,
    /// Share of chemical, thermal and blast damage the core takes.
    pub core_share: f32,
    /// Effective units at which a direct ignition reaches full intensity.
    pub ignition_full_units: f32,
}

impl Default for DamageTuning {
    fn default() -> Self {
        Self {
            corrosion_per_point: 20.0,
            fire_points_per_second: 0.25,
            impact_per_point: 10.0,
            core_share: 0.5,
            ignition_full_units: 5.0,
        }
    }
}

impl BlobScript {
    pub fn validate(&self) -> Result<(), String> {
        // Bitmasks in `BlobProgress` and the replicated `u8` index bound this.
        if self.sites.len() < 4 || self.sites.len() > 64 {
            return Err("Blob graph needs 4..=64 finite sites".into());
        }
        if [
            self.growth_seconds,
            self.bud_seconds,
            self.suppression_seconds,
            self.wither_seconds,
            self.treatment_units,
            self.infestation_drain_seconds,
            self.infestation_injury_seconds,
            self.core_attack_seconds,
            self.core_warning_seconds,
            self.damage.corrosion_per_point,
            self.damage.fire_points_per_second,
            self.damage.impact_per_point,
            self.damage.core_share,
            self.damage.ignition_full_units,
        ]
        .into_iter()
        .any(|seconds| !seconds.is_finite() || seconds <= 0.0)
            || self.joint_strikes == 0
            || self.core_strikes == 0
            || self.core_attack_brute <= 0
            || self.infestation_injury_toxin <= 0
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
            if let Some(department) = &site.infests {
                // Either the foothold behind the department's own door, or
                // growth spreading from inside that same department.
                let from_inside = site
                    .parent
                    .as_ref()
                    .and_then(|parent| self.sites.iter().find(|other| &other.id == parent))
                    .is_some_and(|parent| parent.infests.as_ref() == Some(department));
                if crate::orders::Department::from_role(department).is_none()
                    || !matches!(site.role, SiteRole::Joint | SiteRole::Surface)
                    || (site.door_bridge.is_none() && !from_inside)
                {
                    return Err(format!(
                        "{} infests `{department}` without being behind its door or inside it",
                        site.id
                    ));
                }
            }
        }
        if self.cores().is_empty() {
            return Err("Blob graph needs at least one core".into());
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
                && (site.role == SiteRole::Supply || site.initially_active)
            {
                return Err(format!(
                    "{} must begin dormant beyond its door and cannot be a supply node",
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

    /// Every spawn: one core per tree.
    pub fn cores(&self) -> Vec<usize> {
        (0..self.sites.len())
            .filter(|&index| self.sites[index].role == SiteRole::Core)
            .collect()
    }

    /// Strike-equivalent points that destroy this site.
    pub fn threshold(&self, index: usize) -> f32 {
        match self.sites[index].role {
            SiteRole::Core => f32::from(self.core_strikes),
            SiteRole::Joint | SiteRole::Supply => f32::from(self.joint_strikes),
            SiteRole::Surface => 1.0,
        }
    }

    /// The core whose tree this site belongs to.
    fn root_of(&self, mut index: usize) -> usize {
        let mut steps = 0;
        while let Some(parent) = self.parent_index(index) {
            index = parent;
            steps += 1;
            if steps > self.sites.len() {
                break;
            }
        }
        index
    }

    /// The map spots of the tree that grows from `core`.
    pub fn tree_spots(&self, core: usize) -> Vec<&str> {
        (0..self.sites.len())
            .filter(|&index| self.root_of(index) == core)
            .map(|index| self.sites[index].spot.as_str())
            .collect()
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

    /// Living tissue that chemistry, fire and blasts can still hurt.
    fn living(self) -> bool {
        matches!(
            self,
            Self::Active
                | Self::Budding { .. }
                | Self::Suppressed { .. }
                | Self::SuppressedBud { .. }
                | Self::Recovering { .. }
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
    /// Permanent strike-equivalent damage from corrosion, fire, heat and
    /// blasts, on top of `rupture`'s accepted punches.
    #[serde(default)]
    pub damage: f32,
    /// A direct ignition still burning on the tissue.
    #[serde(default)]
    pub burn_intensity: f32,
    #[serde(default)]
    pub burn_left: f32,
    /// How fiercely it burned on the last step, own fire or neighbours'.
    /// Rebuilt every step, so never saved.
    #[serde(skip)]
    pub burning_now: f32,
}

impl SiteState {
    /// Every committed wound, punches and chemistry alike.
    pub fn wounds(&self) -> f32 {
        f32::from(self.rupture) + self.damage
    }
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
    /// Which spawn this run grew from. Only that core's tree is ever alive
    /// or present in the world.
    #[serde(default)]
    pub core: usize,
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
    pub fn new(script: &BlobScript, core: usize) -> Result<Self, String> {
        script.validate()?;
        if script.sites.get(core).map(|site| site.role) != Some(SiteRole::Core) {
            return Err(format!("site {core} is not a Blob core"));
        }
        Ok(Self {
            sites: script
                .sites
                .iter()
                .enumerate()
                .map(|(index, site)| SiteState {
                    stage: if site.initially_active && script.root_of(index) == core {
                        SiteStage::Active
                    } else {
                        SiteStage::Dormant
                    },
                    rupture: 0,
                    established_seconds: 0.0,
                    damage: 0.0,
                    burn_intensity: 0.0,
                    burn_left: 0.0,
                    burning_now: 0.0,
                })
                .collect(),
            growth_left: script.growth_seconds,
            cursor: 0,
            resolved: false,
            overrun_left: None,
            core_attack_left: script.core_attack_seconds,
            core_warned: false,
            core,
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
        if state.wounds() >= script.threshold(index) {
            self.destroy(script, index);
        }
        true
    }

    /// Every way of killing tissue ends here: severing, downstream withering
    /// and, for the core, the end of the run.
    fn destroy(&mut self, script: &BlobScript, index: usize) {
        let state = &mut self.sites[index];
        state.stage = SiteStage::Spent;
        state.burn_intensity = 0.0;
        state.burn_left = 0.0;
        if script.sites[index].role == SiteRole::Core {
            self.resolved = true;
        }
        self.disconnect(script);
    }

    /// Chemical, thermal or blast damage, in strike-equivalent points. Needs
    /// no open sheath; the core takes only its share. True when it kills.
    pub fn harm(&mut self, script: &BlobScript, index: usize, points: f32) -> bool {
        let Some(state) = self.sites.get_mut(index) else {
            return false;
        };
        if !state.stage.living() || !points.is_finite() || points <= 0.0 {
            return false;
        }
        let share = if script.sites[index].role == SiteRole::Core {
            script.damage.core_share
        } else {
            1.0
        };
        state.damage += points * share;
        if state.wounds() >= script.threshold(index) - 1e-4 {
            self.destroy(script, index);
            return true;
        }
        false
    }

    /// Peels a structural sheath back without clearing anything. Thin growth
    /// has no sheath, so this leaves it be.
    pub fn open(&mut self, script: &BlobScript, index: usize) -> bool {
        script
            .sites
            .get(index)
            .is_some_and(|site| site.role != SiteRole::Surface)
            && self.suppress(script, index)
    }

    pub fn ignite(&mut self, script: &BlobScript, index: usize, intensity: f32, seconds: f32) {
        let Some(state) = self.sites.get_mut(index) else {
            return;
        };
        if !state.stage.living() || intensity <= 0.0 || seconds <= 0.0 {
            return;
        }
        state.burn_intensity = state.burn_intensity.max(intensity);
        state.burn_left = state.burn_left.max(seconds);
        self.open(script, index);
    }

    pub fn extinguish(&mut self, index: usize) -> bool {
        let Some(state) = self.sites.get_mut(index) else {
            return false;
        };
        let was = state.burn_left > 0.0;
        state.burn_intensity = 0.0;
        state.burn_left = 0.0;
        was
    }

    /// One applied dose. Cleaner opens (or clears thin growth) and puts fire
    /// out; corrosion opens and eats; ignition sets the tissue alight.
    pub fn treat(
        &mut self,
        script: &BlobScript,
        index: usize,
        treatment: &Treatment,
        cleaning_threshold: f32,
    ) -> TreatOutcome {
        let mut out = TreatOutcome::default();
        if self
            .sites
            .get(index)
            .is_none_or(|state| !state.stage.living())
        {
            return out;
        }
        let cleans = treatment.cleaning > 0.0 && treatment.cleaning >= cleaning_threshold - 1e-4;
        if cleans || treatment.extinguishes {
            out.doused = self.extinguish(index);
        }
        if cleans {
            out.cleaned = self.suppress(script, index);
        }
        if treatment.corrosion > 0.0 && self.sites[index].stage.living() {
            out.corroded = true;
            self.open(script, index);
            self.harm(
                script,
                index,
                treatment.corrosion / script.damage.corrosion_per_point,
            );
        }
        if let Some((intensity, seconds)) = treatment.ignition {
            if self.sites[index].stage.living() {
                self.ignite(script, index, intensity, seconds);
                out.ignited = true;
            }
        }
        out.killed = self.sites[index].stage == SiteStage::Spent;
        out
    }

    /// How fiercely each site is burning: its own ignition, or the strongest
    /// flame touching it (`around`), never the two added together.
    pub fn burning(&self, index: usize, around: f32) -> f32 {
        let state = &self.sites[index];
        let own = if state.burn_left > 0.0 {
            state.burn_intensity
        } else {
            0.0
        };
        own.max(around)
    }

    /// One step of fire. Burning tissue stays open, cannot bud or prepare an
    /// attack, and is eaten at the tuned rate. Returns the sites it killed.
    pub fn burn(&mut self, script: &BlobScript, dt: f32, around: &[f32]) -> Vec<usize> {
        let mut killed = Vec::new();
        if !dt.is_finite() || dt <= 0.0 {
            return killed;
        }
        for index in 0..self.sites.len() {
            let intensity = self.burning(index, around.get(index).copied().unwrap_or(0.0));
            let state = &mut self.sites[index];
            state.burning_now = if state.stage.living() { intensity } else { 0.0 };
            state.burn_left = (state.burn_left - dt).max(0.0);
            if state.burn_left <= 0.0 {
                state.burn_intensity = 0.0;
            }
            if intensity <= 0.0 || !state.stage.living() {
                continue;
            }
            self.open(script, index);
            if self.harm(
                script,
                index,
                script.damage.fire_points_per_second * intensity * dt,
            ) {
                killed.push(index);
            }
        }
        killed
    }

    /// Growth is budding through a department door right now.
    pub fn breaching(&self, script: &BlobScript) -> bool {
        script.sites.iter().zip(&self.sites).any(|(def, state)| {
            def.door_bridge.is_some()
                && def.infests.is_some()
                && matches!(
                    state.stage,
                    SiteStage::Budding { .. } | SiteStage::SuppressedBud { .. }
                )
        })
    }

    /// Whether this site belongs to the tree that spawned this run.
    pub fn in_play(&self, script: &BlobScript, index: usize) -> bool {
        script.root_of(index) == self.core
    }

    #[cfg(test)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreatOutcome {
    pub cleaned: bool,
    pub corroded: bool,
    pub ignited: bool,
    pub doused: bool,
    pub killed: bool,
}

/// Authority-only state. World entities are rebuilt from this after loading.
#[derive(Resource, Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlobProgress {
    pub campaign: Option<CampaignId>,
    pub run: Option<BlobRun>,
    pub announced: bool,
    /// Actual growth the crew reported or the chemists examined. A new career
    /// or a new Blob does not know the last operation's route.
    #[serde(default)]
    pub(crate) observation: Option<GrowthObservation>,
    /// Sites whose door-pressing has been reported, one bit per site.
    #[serde(default)]
    pub door_warnings: u64,
    /// Department takeovers already reported, one bit per site.
    #[serde(default)]
    pub infest_reports: u64,
    /// Accumulated department-seconds of coverage toward the next stability hit.
    #[serde(default)]
    pub drain_clock: f32,
    /// Time toward the next chance for growth to injure nearby crew.
    #[serde(default)]
    pub injury_clock: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GrowthObservation {
    pub site: String,
    pub place: String,
    #[serde(default)]
    pub inspected: bool,
}

fn observe_growth(
    site: &SiteDef,
    areas: Option<&crate::lab::WalkableAreas>,
    at: Vec3,
    inspected: bool,
) -> GrowthObservation {
    let room = areas.and_then(|areas| areas.room_at(at));
    let place = match room {
        Some("Maintenance") | None => match site.id.as_bytes().first() {
            Some(b'a') => "maintenance by the south stair",
            Some(b'b') => "maintenance behind Bridge Operations",
            Some(b'c') => "the east maintenance ring behind Botany",
            Some(b'd') => "the west maintenance ring behind Engineering",
            _ => "the maintenance passages",
        },
        Some("Lower Maintenance") => "lower maintenance under Service, via the south stair",
        Some(room) => room,
    };
    GrowthObservation { site: site.id.clone(), place: place.into(), inspected }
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
    /// The site feeding this one, so every peer can paint the connection
    /// from replicated positions alone.
    pub parent: Option<u8>,
    pub role: SiteRole,
    pub mount: SiteMount,
    pub stage: BlobVisualStage,
    /// Durable structural wounds shown by pixel-painted marks on the surface.
    pub rupture: u8,
    pub warning: bool,
    /// Coarse public art density, not a per-frame age replication stream.
    pub spread: u8,
    /// How far a bud has crept from its parent, 0 to [`GROWN`]. Coarse, so a
    /// long bud replicates a handful of times rather than every frame.
    pub grown: u8,
    /// How fiercely it is burning, 0 (not) to 4.
    pub burn: u8,
    /// Progress through the current timed stage (open, recovering,
    /// withering), 0 to [`GROWN`], so the sheath closes on the real clock.
    pub phase: u8,
    /// How much of the tissue chemistry and fire have eaten, 0 to 10.
    pub seared: u8,
}

/// A fully grown site's `BlobSite::grown`.
const GROWN: u8 = 20;

fn phase(stage: SiteStage, script: &BlobScript) -> u8 {
    let done =
        |left: f32, total: f32| ((1.0 - left / total).clamp(0.0, 1.0) * f32::from(GROWN)) as u8;
    match stage {
        SiteStage::Suppressed { left } | SiteStage::SuppressedBud { left } => {
            done(left, script.suppression_seconds)
        }
        SiteStage::Recovering { left } => done(left, script.bud_seconds),
        SiteStage::Withering { left } => done(left, script.wither_seconds),
        SiteStage::Spent => GROWN,
        _ => 0,
    }
}

fn grown(stage: SiteStage, bud_seconds: f32) -> u8 {
    match stage {
        // A suppressed bud starts over, so it shows pulled back.
        SiteStage::Dormant | SiteStage::SuppressedBud { .. } => 0,
        SiteStage::Budding { left } => {
            ((1.0 - left / bud_seconds).clamp(0.0, 1.0) * f32::from(GROWN)) as u8
        }
        _ => GROWN,
    }
}

impl BlobSite {
    pub(crate) fn label(self) -> &'static str {
        if self.rupture > 0
            && !matches!(
                self.stage,
                BlobVisualStage::Spent | BlobVisualStage::Withering
            )
            && matches!(
                self.role,
                SiteRole::Core | SiteRole::Joint | SiteRole::Supply
            )
        {
            return match (self.role, self.stage) {
                (SiteRole::Core, BlobVisualStage::Open) => "Scarred heaving mass, skin peeled back",
                (SiteRole::Core, _) => "Scarred heaving mass",
                (_, BlobVisualStage::Open) => "Torn knot of growth, skin peeled back",
                _ => "Scarred knot of growth",
            };
        }
        match (self.role, self.stage) {
            (_, BlobVisualStage::Dormant | BlobVisualStage::Spent) => "Dry, grey residue",
            (_, BlobVisualStage::Budding) => "Swelling growth",
            (SiteRole::Surface, _) => "Thin growth",
            (SiteRole::Core, BlobVisualStage::Open) => "Heaving mass, its skin peeled back",
            (SiteRole::Joint | SiteRole::Supply, BlobVisualStage::Open) => {
                "Knot of growth, its skin peeled back"
            }
            (SiteRole::Core, _) => "Heaving mass",
            _ => "Knot of growth",
        }
    }
}

/// Sent only by the existing melee validator, after hand, reach, occlusion,
/// capacity to fight, and cooldown have all passed.
#[derive(Message, Clone, Copy, Debug)]
pub struct BlobHit {
    pub target: Entity,
    /// Which way the blow travelled, attacker to tissue.
    pub direction: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlobReactionKind {
    /// A punch on a closed sheath: a dent and a spasm, nothing committed.
    ProtectedPunch,
    /// A punch on open tissue: torn, spraying.
    ExposedPunch,
    Cleaned,
    Corroded,
    Ignited,
    /// Heat or a blast reached it.
    Scorched,
    /// It died: a burst, then the collapse.
    Ruptured,
    /// The core lashed out.
    CorePulse,
}

/// A confirmed outcome, sent once as it happens so every peer can animate it.
/// Late joiners see the condition (`BlobSite`), never old impacts replayed.
#[derive(Message, Clone, Copy, Debug, Serialize, Deserialize, MapEntities)]
pub struct BlobReaction {
    #[entities]
    pub target: Entity,
    pub kind: BlobReactionKind,
    pub direction: Vec3,
    pub strength: f32,
}

fn react(
    reactions: &mut MessageWriter<ToClients<BlobReaction>>,
    target: Entity,
    kind: BlobReactionKind,
    direction: Vec3,
    strength: f32,
) {
    reactions.write(ToClients {
        targets: SendTargets::All,
        message: BlobReaction {
            target,
            kind,
            direction,
            strength,
        },
    });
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
    script: Option<Res<Script>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut progress: ResMut<BlobProgress>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(blob_id) = blob_arc(&campaign).map(|arc| arc.id) else {
        requests.clear();
        return;
    };
    for request in requests.read() {
        let Ok((site, at)) = sites.get(request.target) else {
            continue;
        };
        if site.campaign != blob_id.0 {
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
        if reachable(from, site, at, crate::interaction::REACH, &solids).is_none() {
            continue;
        }
        let description = match (site.role, site.stage) {
            (_, BlobVisualStage::Dormant) => "Dull, dry tissue. Nothing is moving in it yet.",
            (_, BlobVisualStage::Spent | BlobVisualStage::Withering) => {
                "Grey and brittle. Whatever fed it has stopped."
            }
            (SiteRole::Surface, _) => {
                "A thin skin of growth, barely rooted. It shrinks from anything that smells of cleaning fluid."
            }
            (_, BlobVisualStage::Open) => {
                "The rubbery skin has shrunk back. Underneath, something soft is pumping."
            }
            _ => {
                "A thick knot under a rubbery skin, pumping something along the vein. It shrinks from anything that smells of cleaning fluid."
            }
        };
        if !matches!(site.stage, BlobVisualStage::Dormant | BlobVisualStage::Spent | BlobVisualStage::Withering) {
            if let Some(def) = script.as_ref().and_then(|script| script.sites.get(usize::from(site.index))) {
                progress.observation = Some(observe_growth(def, areas.as_deref(), at.translation, true));
            }
        }
        radio.push(RadioEntry::new(RadioChannel::Lab, description).silent());
    }
}

/// What one applied dose does to tissue, read off its reagents' authored
/// world effects, weighted by how much of each is there and how pure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Treatment {
    /// Clean strength x purity x units.
    pub cleaning: f32,
    /// Corrode strength x purity x units.
    pub corrosion: f32,
    /// Direct ignition: (intensity, seconds).
    pub ignition: Option<(f32, f32)>,
    pub extinguishes: bool,
    /// Fuel, ignition or flammables: the dose also goes on into the world.
    pub pyrotechnic: bool,
}

impl Treatment {
    pub fn of(dose: &Solution, db: &ChemDb, tuning: &DamageTuning) -> Self {
        let mut out = Self::default();
        for (reagent, amount) in dose.iter() {
            let purity = dose.purity_of(reagent).clamp(0.0, 1.0);
            let effective = amount.as_f32().max(0.0) * purity;
            let def = db.reagents.get(reagent);
            out.pyrotechnic |= def.material.fuel.is_some();
            for effect in &def.world_effects {
                match *effect {
                    WorldEffect::Clean { strength } => out.cleaning += strength * effective,
                    WorldEffect::Corrode { strength } => out.corrosion += strength * effective,
                    WorldEffect::Ignite { intensity, seconds } => {
                        out.pyrotechnic = true;
                        let scale = (effective / tuning.ignition_full_units).clamp(0.0, 1.0);
                        let (intensity, seconds) = (intensity * purity * scale, seconds * purity);
                        if intensity > 0.0 && seconds > 0.0 {
                            let (best, longest) = out.ignition.unwrap_or_default();
                            out.ignition = Some((best.max(intensity), longest.max(seconds)));
                        }
                    }
                    WorldEffect::Flammable { .. } => out.pyrotechnic = true,
                    WorldEffect::Extinguish { .. } => out.extinguishes |= effective > 0.0,
                    _ => {}
                }
            }
        }
        out
    }
}

/// The cleaning strength of `treatment_units` of pure treatment reagent: any
/// cleaner at least that strong opens tissue the way Space Cleaner does.
fn cleaning_threshold(script: &BlobScript, db: &ChemDb) -> f32 {
    let strength = db
        .reagents
        .get(db.reagent(&script.treatment))
        .world_effects
        .iter()
        .filter_map(|effect| match effect {
            WorldEffect::Clean { strength } => Some(*strength),
            _ => None,
        })
        .fold(0.0_f32, f32::max);
    strength.max(1.0) * script.treatment_units
}

/// Marks a spill released by a direct application, so its corrosion is not
/// counted a second time against the tissue it was already applied to.
#[derive(Component)]
struct DirectRelease;

#[allow(clippy::too_many_arguments)]
fn apply_chemistry(
    mut commands: Commands,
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
    mut reactions: MessageWriter<ToClients<BlobReaction>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
) {
    let (Some(script), Some(db)) = (script, db) else {
        return;
    };
    let Some(blob_id) = blob_arc(&campaign)
        .filter(|arc| arc.outcome.is_none())
        .map(|arc| arc.id)
    else {
        return;
    };
    let BlobProgress { run, observation, .. } = &mut *progress;
    let Some(run) = run.as_mut() else {
        return;
    };
    let threshold = cleaning_threshold(&script.0, &db);
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok((site, at)) = sites.get(target) else {
            continue;
        };
        let Some(index) = site_index(site, blob_id, run.sites.len()) else {
            continue;
        };
        if !run.sites[index].stage.living() {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((actor, body)) = actors.get(player) else {
            continue;
        };
        if body.0.collapsed && request.spray_payload.is_none() {
            continue;
        }
        let Some(item) = request
            .spray_payload
            .or_else(|| item_in_hand(player, request.hand, &inventory))
        else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        let impact = request.spray_payload.is_some();
        if kind.is_spray() && !impact {
            continue;
        }
        if !matches!(
            kind,
            ContainerKind::Beaker
                | ContainerKind::LargeBeaker
                | ContainerKind::Bottle
                | ContainerKind::SprayBottle
        ) && !kind.is_spray()
        {
            continue;
        }
        let from = actor.translation;
        let Some(touched) = (if impact {
            request.point.or(Some(at.translation))
        } else {
            reachable(from, site, at, kind.reach(), &solids)
        }) else {
            continue;
        };
        let (dose, _) = container.mutate(&db, |solution| solution.split(kind.application_dose()));
        if dose.is_empty() {
            continue;
        }
        *observation = Some(observe_growth(&script.sites[index], areas.as_deref(), at.translation, true));
        run.chemical_attempts = run.chemical_attempts.saturating_add(1);
        let treatment = Treatment::of(&dose, &db, &script.0.damage);
        let outcome = run.treat(&script.0, index, &treatment, threshold);
        if outcome.cleaned {
            run.effective_doses = run.effective_doses.saturating_add(1);
        }
        let toward = (touched - from).normalize_or_zero();
        for (happened, kind, strength) in [
            (outcome.cleaned, BlobReactionKind::Cleaned, 1.0),
            (
                outcome.corroded,
                BlobReactionKind::Corroded,
                treatment.corrosion / script.0.damage.corrosion_per_point,
            ),
            (
                outcome.ignited,
                BlobReactionKind::Ignited,
                treatment.ignition.map_or(0.0, |(intensity, _)| intensity),
            ),
            (outcome.killed, BlobReactionKind::Ruptured, 1.0),
        ] {
            if happened {
                react(&mut reactions, target, kind, toward, strength);
            }
        }
        if let Some(sounds) = sounds.as_mut() {
            if outcome.corroded {
                sounds.write(EmitWorldSfx::new(Sfx::Corrosion, touched));
            }
            if outcome.ignited {
                sounds.write(EmitWorldSfx::new(Sfx::Ignite, touched));
            }
        }
        // Fuel and fire carry on as real chemistry: the spill on the tissue's
        // own surface can burn, spread, or wait for a spark like any other.
        if treatment.pyrotechnic {
            let footing = footing(at, site.mount);
            let spill = if site.mount == SiteMount::Floor {
                let point = at.translation.with_y(footing.foot.y + 0.05);
                crate::chem_world::spawn_puddle(&mut commands, dose, point, Some(player))
            } else {
                crate::chem_world::spawn_film(
                    &mut commands,
                    dose,
                    footing.anchor,
                    footing.normal,
                    Some(player),
                )
            };
            if let Some(spill) = spill {
                commands.entity(spill).insert(DirectRelease);
            }
        }
        let (line, good) = if outcome.killed {
            ("It splits open and slumps.", true)
        } else if outcome.ignited {
            ("The growth writhes as it catches.", true)
        } else if outcome.corroded {
            ("The tissue blisters and sloughs where it hit.", true)
        } else if outcome.cleaned {
            (
                "The skin shrinks back from the splash, baring something soft underneath.",
                true,
            )
        } else if outcome.doused {
            ("The flames on it gutter out.", false)
        } else {
            ("The growth barely notices that.", false)
        };
        let entry = RadioEntry::new(RadioChannel::Lab, line).silent();
        radio.push(if good { entry.positive() } else { entry });
    }
}

fn receive_strikes(
    mut hits: MessageReader<BlobHit>,
    script: Option<Res<Script>>,
    campaign: Res<Campaign>,
    mut progress: ResMut<BlobProgress>,
    sites: Query<&BlobSite>,
    mut radio: ResMut<RadioLog>,
    mut reactions: MessageWriter<ToClients<BlobReaction>>,
) {
    let (Some(script), Some(run)) = (script, progress.run.as_mut()) else {
        return;
    };
    let Some(blob_id) = blob_arc(&campaign)
        .filter(|arc| arc.outcome.is_none())
        .map(|arc| arc.id)
    else {
        return;
    };
    for hit in hits.read() {
        let Ok(site) = sites.get(hit.target) else {
            continue;
        };
        let Some(index) = site_index(site, blob_id, run.sites.len()) else {
            continue;
        };
        run.melee_attempts = run.melee_attempts.saturating_add(1);
        if run.strike(&script.0, index) {
            run.effective_hits = run.effective_hits.saturating_add(1);
            let killed = run.sites[index].stage == SiteStage::Spent;
            react(
                &mut reactions,
                hit.target,
                BlobReactionKind::ExposedPunch,
                hit.direction,
                1.0,
            );
            if killed {
                react(
                    &mut reactions,
                    hit.target,
                    BlobReactionKind::Ruptured,
                    hit.direction,
                    1.0,
                );
            }
            radio.push(
                RadioEntry::new(
                    RadioChannel::Lab,
                    if killed {
                        "It tears apart."
                    } else {
                        "It tears, but it's still pumping."
                    },
                )
                .positive()
                .silent(),
            );
        } else if matches!(
            site.role,
            SiteRole::Core | SiteRole::Supply | SiteRole::Joint
        ) && run.sites[index].stage.living()
        {
            react(
                &mut reactions,
                hit.target,
                BlobReactionKind::ProtectedPunch,
                hit.direction,
                1.0,
            );
            radio.push(
                RadioEntry::new(
                    RadioChannel::Lab,
                    "The blow sinks into the rubbery skin and does nothing.",
                )
                .silent(),
            );
        }
    }
}

/// Chemistry that reaches tissue without being aimed at it: fire burning
/// against it, a corrosive or extinguishing spill landing beside it, and the
/// heat and blast of reactions going off nearby.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn expose_to_world(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Res<Campaign>,
    db: Option<Res<ChemDb>>,
    mut progress: ResMut<BlobProgress>,
    mut impacts: MessageReader<crate::hazards::ReactionImpact>,
    sites: Query<(Entity, &BlobSite, &Transform)>,
    puddles: Query<(&Transform, &ChemicalPuddle)>,
    fresh: Query<(&Transform, &ChemicalPuddle), (Added<ChemicalPuddle>, Without<DirectRelease>)>,
    solids: Query<(&Transform, &Solid)>,
    mut reactions: MessageWriter<ToClients<BlobReaction>>,
) {
    let (Some(script), Some(db)) = (script, db) else {
        impacts.clear();
        return;
    };
    let script = &script.0;
    let Some(blob_id) = blob_arc(&campaign)
        .filter(|arc| arc.outcome.is_none())
        .map(|arc| arc.id)
    else {
        impacts.clear();
        return;
    };
    let Some(run) = progress.run.as_mut() else {
        impacts.clear();
        return;
    };
    let live: Vec<(Entity, usize, &BlobSite, &Transform)> = sites
        .iter()
        .filter_map(|(entity, site, at)| {
            site_index(site, blob_id, run.sites.len()).map(|index| (entity, index, site, at))
        })
        .collect();
    let mut around = vec![0.0_f32; run.sites.len()];
    let mut killed = Vec::new();
    for &(entity, index, site, at) in &live {
        if !run.sites[index].stage.living() {
            continue;
        }
        // The strongest flame against it, not the sum of every puddle.
        for (spill, puddle) in &puddles {
            if puddle.ignited
                && spill_reaches(
                    spill.translation,
                    puddle.radius,
                    puddle.normal,
                    site,
                    at,
                    &solids,
                )
            {
                around[index] = around[index].max(puddle.ignition_intensity.max(0.75));
            }
        }
        let mut corrosion = 0.0;
        let mut doused = false;
        for (spill, puddle) in &fresh {
            let solution = &puddle.solution;
            for (reagent, amount) in solution.iter() {
                let purity = solution.purity_of(reagent).clamp(0.0, 1.0);
                for effect in &db.reagents.get(reagent).world_effects {
                    match *effect {
                        // The same footprint a corrosive spill has on a door.
                        WorldEffect::Corrode { strength }
                            if spill_reaches(
                                spill.translation,
                                0.65 + strength * purity * 0.45,
                                puddle.normal,
                                site,
                                at,
                                &solids,
                            ) =>
                        {
                            corrosion += strength * purity * amount.as_f32();
                        }
                        WorldEffect::Extinguish { radius, .. }
                            if spill_reaches(
                                spill.translation,
                                radius * purity.sqrt(),
                                puddle.normal,
                                site,
                                at,
                                &solids,
                            ) =>
                        {
                            doused = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        if doused && run.extinguish(index) {
            around[index] = 0.0;
        }
        if corrosion > 0.0 {
            run.open(script, index);
            let points = corrosion / script.damage.corrosion_per_point;
            react(
                &mut reactions,
                entity,
                BlobReactionKind::Corroded,
                Vec3::NEG_Y,
                points,
            );
            if run.harm(script, index, points) {
                killed.push((entity, Vec3::Y));
            }
        }
    }
    for impact in impacts.read() {
        for &(entity, index, site, at) in &live {
            if !run.sites[index].stage.living() {
                continue;
            }
            let point = tissue_point(site, at, impact.origin);
            let distance = point.distance(impact.origin);
            let mut damage = chem_sim::body::explosion_damage(impact.blast, distance)
                .total()
                .as_f32();
            if distance < 1.5 {
                damage += impact.burn.max(0.0) * (1.0 - distance / 1.5);
            }
            if damage <= 0.0 || occluded(impact.origin, point, solids.iter()) {
                continue;
            }
            let direction = (point - impact.origin).normalize_or(Vec3::Y);
            let points = damage / script.damage.impact_per_point;
            run.open(script, index);
            react(
                &mut reactions,
                entity,
                BlobReactionKind::Scorched,
                direction,
                points,
            );
            if run.harm(script, index, points) {
                killed.push((entity, direction));
            }
        }
    }
    let dt = time.delta_secs().clamp(0.0, 0.25);
    for index in run.burn(script, dt, &around) {
        if let Some(&(entity, ..)) = live.iter().find(|(_, other, ..)| *other == index) {
            killed.push((entity, Vec3::Y));
        }
    }
    for (entity, direction) in killed {
        react(
            &mut reactions,
            entity,
            BlobReactionKind::Ruptured,
            direction,
            1.0,
        );
    }
}

/// One positional sound per confirmed reaction, from where it happened.
/// Corrosion and ignition already sound off at their own call sites.
fn play_reaction_sounds(
    mut reactions: MessageReader<ToClients<BlobReaction>>,
    sites: Query<(&BlobSite, &Transform)>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for ToClients { message, .. } in reactions.read() {
        let sound = match message.kind {
            BlobReactionKind::ProtectedPunch | BlobReactionKind::ExposedPunch => Sfx::BlobStruck,
            BlobReactionKind::Ruptured => Sfx::BlobBurst,
            BlobReactionKind::CorePulse => Sfx::BlobAttack,
            _ => continue,
        };
        let (Some(sounds), Ok((site, at))) = (sounds.as_mut(), sites.get(message.target)) else {
            continue;
        };
        sounds.write(EmitWorldSfx::new(sound, tissue_center(site, at)));
    }
}

/// The spawns whose whole tree stands clear of every other live arc's sites,
/// or every spawn when none is: the Blob never refuses to grow.
fn clear_cores(
    script: &BlobScript,
    spots: &CrisisSpots,
    others: &[AntagId],
    claims: &crate::arc::director::Claims,
) -> Vec<usize> {
    let cores = script.cores();
    let clear: Vec<usize> = cores
        .iter()
        .copied()
        .filter(|&core| {
            let tree: Vec<Vec3> = script
                .tree_spots(core)
                .into_iter()
                .filter_map(|spot| spots.get(spot))
                .map(|at| at.translation)
                .collect();
            crate::arc::director::clear_of(&tree, others, claims)
        })
        .collect();
    if clear.is_empty() {
        cores
    } else {
        clear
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
    mut leases: ResMut<crate::arc::director::PressureLeases>,
    spy: Option<Res<crate::spy::Script>>,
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
    let Some(blob_id) = blob_arc(&campaign).map(|arc| arc.id) else {
        return;
    };
    if progress.campaign != Some(blob_id)
        || progress
            .run
            .as_ref()
            .is_none_or(|run| run.sites.len() != script.sites.len())
    {
        let others: Vec<AntagId> = campaign
            .arcs()
            .filter(|arc| arc.outcome.is_none() && arc.antag != AntagId::Blob)
            .map(|arc| arc.antag)
            .collect();
        let claims = crate::arc::director::claims(&spots, None, None, spy.as_deref());
        let cores = clear_cores(script, &spots, &others, &claims);
        let core = cores[rand::random_range(0..cores.len())];
        // An arc saved under the old storyline (`arc::adopt_replacements`)
        // may carry department help the Blob has no use for.
        if campaign
            .active_by_id(blob_id)
            .is_some_and(|arc| arc.countered.contains(&true))
        {
            if let Some(arc) = campaign.active_by_id_mut(blob_id) {
                arc.countered.fill(false);
            }
        }
        progress.campaign = Some(blob_id);
        progress.run = BlobRun::new(script, core).ok();
        progress.announced = false;
        progress.observation = None;
        progress.door_warnings = 0;
        progress.infest_reports = 0;
        progress.drain_clock = 0.0;
        progress.injury_clock = 0.0;
        info!("blob: spawned at {}", script.sites[core].id);
    }
    let Some(run) = progress.run.as_mut() else {
        return;
    };
    let dt = time.delta_secs().clamp(0.0, 0.25);
    // Budding through a department door is the Blob's urgent phase. While
    // another arc holds the station's attention, department doors stay shut
    // to it and the front grows along the hallways instead.
    let may_breach = leases.room_for(blob_id, chemists.iter().count());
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
            open[index] = door.open && (may_breach || site.infests.is_none());
            break;
        }
    }
    run.tick_with_gates(script, dt, &open);
    leases.set(blob_id, run.breaching(script));
    // Read-only until there is something to write: a mutable borrow marks the
    // campaign changed, and every change is broadcast to guests.
    if campaign
        .active_by_id(blob_id)
        .is_none_or(|blob| blob.outcome.is_some())
    {
        return;
    }
    if run.resolved {
        if let (Some(arc), Some(blob)) = (arc, campaign.active_by_id_mut(blob_id)) {
            crate::arc::finish_with_line(
                &arc.0,
                blob,
                ArcOutcome::StoppedDirectly,
                &mut radio,
                Some("The Blob core ruptured. The remaining branches are withering."),
            );
        }
        return;
    }
    // Reaching a department is not a loss by itself: it takes that department
    // over (`apply_infestation`), and the station's stability pays for it.
    run.overrun_left = None;
    let core = run.core;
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
        at.distance(origin) <= CORE_ATTACK_METRES
            && crate::interaction::clear_line(origin, at, &solids)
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
                "The mass heaves and tightens. Something is building inside it.",
            )
            .station_wide(),
        );
        if let Some(sounds) = sounds.as_mut() {
            sounds.write(EmitWorldSfx::new(Sfx::StabilityRumble, origin));
        }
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

/// How often the crew get a chance to notice something.
const SIGHTING_SECONDS: f32 = 0.5;

/// Reports go out when a crew member actually sees the growth, in their own
/// words. They say what was seen and roughly where, never what to do.
#[allow(clippy::too_many_arguments)]
fn report_sightings(
    time: Res<Time>,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    campaign: Res<Campaign>,
    mut progress: ResMut<BlobProgress>,
    mut radio: ResMut<RadioLog>,
    crew: Query<(&crate::crew::CrewMember, &Transform, Option<&Body>)>,
    solids: Query<(&Transform, &Solid)>,
    mut clock: Local<f32>,
    smoke: crate::air::SmokeSight,
    mut sightings: crate::arc::discovery::Sightings,
) {
    use crate::arc::discovery::{crew_sighting, where_seen, WitnessFollowup, SIGHT_METRES};
    let blob = crate::arc::AntagId::Blob;
    *clock += time.delta_secs();
    if *clock < SIGHTING_SECONDS || blob_arc(&campaign).is_none_or(|arc| arc.outcome.is_some()) {
        return;
    }
    *clock = 0.0;
    let Some(script) = script else { return };
    let script = &script.0;
    let BlobProgress {
        run,
        announced,
        observation,
        infest_reports,
        door_warnings,
        ..
    } = &mut *progress;
    let Some(run) = run.as_ref() else { return };
    let spot = |index: usize| spots.get(&script.sites[index].spot).map(|t| t.translation);
    let standing = || {
        crew.iter()
            .filter(|(_, _, body)| !body.is_some_and(|body| body.0.collapsed))
            .map(|(member, transform, _)| (member, transform.translation))
    };
    let seen = |index: usize| {
        spot(index).and_then(|at| {
            crew_sighting(at, SIGHT_METRES, standing(), &solids, smoke.get()).map(|w| (w, at))
        })
    };

    // First sighting of any living growth.
    if !*announced {
        let living = (0..script.sites.len()).filter(|&index| run.sites[index].stage.living());
        for index in living {
            if let Some((witness, at)) = seen(index) {
                let seen = observe_growth(&script.sites[index], areas.as_deref(), at, false);
                radio.push(sightings.report(
                    blob,
                    &witness,
                    at,
                    format!(
                        "There's something growing around {}. It's warm, it's moving, and it stinks. The only patch that looked sorry for itself was where somebody's mop bucket slopped on it.",
                        seen.place,
                    ),
                    WitnessFollowup::Sample,
                ));
                if observation.is_none() {
                    *observation = Some(seen);
                }
                *announced = true;
                break;
            }
        }
    }

    for (index, site) in script.sites.iter().enumerate() {
        let (Some(bridge), Some(parent)) =
            (site.door_bridge.as_deref(), script.parent_index(index))
        else {
            continue;
        };
        // A door being forced from the far side, seen from the department.
        if run.sites[parent].stage.conducts() && *door_warnings & (1 << index) == 0 {
            if let Some((witness, at)) = seen(index) {
                // A department's own door, or a maintenance hatch off a hallway.
                let door = match &site.infests {
                    Some(department) => format!("{department} door"),
                    None if bridge.ends_with(".maintenance") => "maintenance door".to_string(),
                    None => "door".to_string(),
                };
                radio.push(
                    sightings
                        .report(
                            blob,
                            &witness,
                            at,
                            format!("Something is leaning on the {door} from the other side. It keeps jerking open on its own."),
                            WitnessFollowup::RadioOnly,
                        )
                        .urgent(),
                );
                *door_warnings |= 1 << index;
            }
        }
        // It got into a department.
        if site.infests.is_some()
            && site.door_bridge.is_some()
            && infesting(run.sites[index].stage)
            && *infest_reports & (1 << index) == 0
        {
            if let Some((witness, at)) = seen(index) {
                radio.push(
                    sightings
                        .report(
                        blob,
                        &witness,
                        at,
                        format!(
                            "It's in here now, {}, creeping across the floor. It's spreading faster than I can back away from it.",
                            where_seen(areas.as_deref(), at)
                        ),
                        WitnessFollowup::Sample,
                    )
                    .station_wide(),
                );
                *infest_reports |= 1 << index;
            }
        }
    }
}

/// A department site that has taken hold. A suppressed foothold is still
/// there; only severing or clearing it hands the ground back.
fn infesting(stage: SiteStage) -> bool {
    matches!(
        stage,
        SiteStage::Active | SiteStage::Recovering { .. } | SiteStage::Suppressed { .. }
    )
}

/// How much of each department the live tree covers, 0 to 1: the share of
/// that department's sites that have taken hold.
fn coverage(script: &BlobScript, run: &BlobRun) -> HashMap<crate::orders::Department, f32> {
    let mut held: HashMap<crate::orders::Department, (u32, u32)> = HashMap::new();
    for (index, site) in script.sites.iter().enumerate() {
        let Some(department) = site
            .infests
            .as_deref()
            .and_then(crate::orders::Department::from_role)
        else {
            continue;
        };
        if !run.in_play(script, index) {
            continue;
        }
        let entry = held.entry(department).or_default();
        entry.1 += 1;
        if infesting(run.sites[index].stage) {
            entry.0 += 1;
        }
    }
    held.into_iter()
        .filter(|(_, (live, _))| *live > 0)
        .map(|(department, (live, total))| (department, live as f32 / total as f32))
        .collect()
}

/// The more of a department the Blob covers, the slower it works and the more
/// accidents it has (`DepartmentSupplies`), the more its crew are hurt by the
/// growth itself, and the faster station stability drains. Clears itself when
/// the Blob is gone.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn apply_infestation(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    mut progress: ResMut<BlobProgress>,
    supplies: Option<ResMut<crate::utility_ai::DepartmentSupplies>>,
    mut stability: MessageWriter<crate::instability::StabilityEvent>,
    mut crew: Query<(&Transform, &mut Body), (With<crate::crew::CrewMember>, Without<Chemist>)>,
) {
    let Some(mut supplies) = supplies else {
        return;
    };
    let live = campaign
        .as_deref()
        .and_then(blob_arc)
        .is_some_and(|arc| arc.outcome.is_none());
    let covered = match (live, script.as_deref(), progress.run.as_ref()) {
        (true, Some(script), Some(run)) if run.sites.len() == script.0.sites.len() => {
            coverage(&script.0, run)
        }
        _ => HashMap::new(),
    };
    let Some(script) = script.as_deref().map(|script| &script.0) else {
        supplies.set_infestation(covered);
        return;
    };
    let dt = time.delta_secs();

    // Stability: one hit per department-interval of full coverage.
    let total: f32 = covered.values().sum();
    if total > 0.0 {
        progress.drain_clock += dt * total;
        while progress.drain_clock >= script.infestation_drain_seconds {
            progress.drain_clock -= script.infestation_drain_seconds;
            stability.write(crate::instability::StabilityEvent::DepartmentOverrun);
        }
    } else {
        progress.drain_clock = 0.0;
    }

    // Injuries: crew working right beside live growth get hurt by it. A real
    // body takes the damage, so Medical hears about it the ordinary way.
    progress.injury_clock += dt;
    if progress.injury_clock >= script.infestation_injury_seconds {
        progress.injury_clock = 0.0;
        if let Some(run) = progress.run.as_ref().filter(|_| live) {
            let growth: Vec<(Vec3, f32)> = script
                .sites
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    run.in_play(script, *index) && infesting(run.sites[*index].stage)
                })
                .filter_map(|(_, site)| {
                    let department = site
                        .infests
                        .as_deref()
                        .and_then(crate::orders::Department::from_role)?;
                    let share = covered.get(&department).copied()?;
                    // Measured at floor-marker height over the floor under the
                    // site, so wall and ceiling growth reaches the crew below it.
                    let spot = spots.get(&site.spot)?;
                    let floor = footing(&spot, site.mount).foot.y;
                    let at = spot.translation.with_y(floor + FLOOR_BELOW_MARKER);
                    Some((at, share))
                })
                .collect();
            for (at, mut body) in &mut crew {
                if body.0.collapsed {
                    continue;
                }
                let exposure = growth
                    .iter()
                    .filter(|(site, _)| {
                        Vec2::new(site.x - at.translation.x, site.z - at.translation.z).length()
                            <= INJURY_METRES
                            && (site.y - at.translation.y).abs() < 1.5
                    })
                    .map(|(_, share)| *share)
                    .fold(0.0_f32, f32::max);
                if exposure > 0.0 && rand::random::<f32>() < exposure {
                    body.0.apply(chem_sim::Damage::of(
                        chem_sim::DamageKind::Toxin,
                        chem_sim::Units::whole(script.infestation_injury_toxin),
                    ));
                }
            }
        }
    }
    supplies.set_infestation(covered);
}

/// How close to live growth a crew member must be working to be hurt by it.
const INJURY_METRES: f32 = 2.5;

#[allow(clippy::too_many_arguments)]
fn sync_world(
    mut commands: Commands,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    campaign: Res<Campaign>,
    progress: Res<BlobProgress>,
    mut sites: Query<(Entity, &mut BlobSite, &mut Interactable)>,
    mut reactions: MessageWriter<ToClients<BlobReaction>>,
    mut pulses: Local<Option<u32>>,
) {
    let (Some(script), Some(run)) = (script, progress.run.as_ref()) else {
        return;
    };
    if run.sites.len() != script.0.sites.len() {
        return;
    }
    let Some(blob_id) = blob_arc(&campaign).map(|arc| arc.id) else {
        return;
    };
    for (index, def) in script.0.sites.iter().enumerate() {
        if !run.in_play(&script.0, index) {
            continue;
        }
        let Some(at) = spots.get(&def.spot) else {
            continue;
        };
        let wanted = BlobSite {
            campaign: blob_id.0,
            index: index as u8,
            parent: script.0.parent_index(index).map(|parent| parent as u8),
            role: def.role,
            mount: def.mount,
            stage: run.sites[index].stage.into(),
            rupture: run.sites[index].wounds().floor().min(255.0) as u8,
            warning: def.role == SiteRole::Core && run.core_warned,
            spread: spread_tier(run.sites[index].established_seconds),
            grown: grown(run.sites[index].stage, script.0.bud_seconds),
            burn: (run.sites[index].burning_now.clamp(0.0, 4.0)).ceil() as u8,
            phase: phase(run.sites[index].stage, &script.0),
            seared: ((run.sites[index].damage / script.0.threshold(index)).clamp(0.0, 1.0) * 10.0)
                .round() as u8,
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
            def.placed(at.translation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
    // The core lashing out, once per pulse, for every peer to see.
    if pulses.is_some_and(|seen| seen < run.core_pulses) {
        if let Some((entity, ..)) = sites
            .iter()
            .find(|(_, site, _)| site.campaign == blob_id.0 && usize::from(site.index) == run.core)
        {
            react(
                &mut reactions,
                entity,
                BlobReactionKind::CorePulse,
                Vec3::Y,
                1.0,
            );
        }
    }
    *pulses = Some(run.core_pulses);
    for (entity, site, _) in &mut sites {
        if site.campaign != blob_id.0
            || usize::from(site.index) >= script.0.sites.len()
            || !run.in_play(&script.0, usize::from(site.index))
        {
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
    /// The latest confirmed reaction still playing out, in the site's frame.
    kick: Option<Kick>,
    /// Size when it died, so the collapse starts from what was there.
    dying_from: f32,
    /// Time toward the next tongue of flame while burning.
    flame_clock: f32,
}

#[derive(Clone, Copy)]
struct Kick {
    kind: BlobReactionKind,
    age: f32,
    direction: Vec3,
    strength: f32,
}

impl Kick {
    fn seconds(self) -> f32 {
        match self.kind {
            BlobReactionKind::ProtectedPunch => 0.45,
            BlobReactionKind::ExposedPunch => 0.6,
            BlobReactionKind::Cleaned => 0.9,
            BlobReactionKind::Corroded => 1.1,
            BlobReactionKind::Ignited => 0.9,
            BlobReactionKind::Scorched => 0.5,
            BlobReactionKind::Ruptured => 0.25,
            BlobReactionKind::CorePulse => 0.5,
        }
    }

    /// 1 at the moment of the reaction, easing to 0.
    fn envelope(self) -> f32 {
        let left = (1.0 - self.age / self.seconds()).clamp(0.0, 1.0);
        left * left
    }
}

/// How long dead tissue takes to collapse once it bursts.
const COLLAPSE_SECONDS: f32 = 1.2;

/// A darkening decal over tissue eaten by chemistry or fire.
#[derive(Component)]
struct BlobSearMark {
    opacity: f32,
}

/// The core's ground cue: the 2.2 m it is about to lash across.
#[derive(Component)]
struct BlobWarningCue {
    opacity: f32,
    flash: f32,
}

/// The core's attack radius, shared by the attack and its ground cue.
const CORE_ATTACK_METRES: f32 = 2.2;

#[derive(Clone, Copy, Debug)]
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

#[derive(Component)]
struct BlobRuptureMark {
    /// The first wound is visible after one hit, the second after two.
    hit: u8,
    opacity: f32,
    stage: BlobVisualStage,
    age: f32,
    fading_from: f32,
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

/// Where each mount's marker sits relative to the surface it grows on. These
/// match the offsets `dress_sites` gives the scene, and the heights markers
/// are authored at in lab.map (floor +40, wall +70, ceiling 10 below the
/// 120-unit ceiling).
const FLOOR_BELOW_MARKER: f32 = 1.0;
const WALL_ABOVE_FLOOR: f32 = 1.75;
const WALL_STANDOFF: f32 = 0.225;
const ROOM_HEIGHT: f32 = 3.0;
/// How far a ceiling site sits out from the wall it climbed.
const CEILING_STANDOFF: f32 = 0.5;
/// Paint sits this far off its surface so it never z-fights.
const LIFT: f32 = 0.01;

/// The surface a site grows on, and the path from it down to the floor.
struct Footing {
    /// On the surface, beside the site.
    anchor: Vec3,
    /// Where it grows on, as a unit normal out of that surface.
    normal: Vec3,
    /// From the anchor down to the floor, painted in this order.
    descent: Vec<TraceSegment>,
    /// Where the descent reaches the floor.
    foot: Vec3,
    ceiling: f32,
}

fn footing(at: &Transform, mount: SiteMount) -> Footing {
    let out = at.rotation * Vec3::Z;
    let marker = at.translation;
    match mount {
        SiteMount::Floor => {
            let anchor = marker - Vec3::Y * (FLOOR_BELOW_MARKER - LIFT);
            Footing {
                anchor,
                normal: Vec3::Y,
                descent: Vec::new(),
                foot: anchor,
                ceiling: anchor.y + ROOM_HEIGHT,
            }
        }
        SiteMount::Wall => {
            let anchor = marker - out * (WALL_STANDOFF - LIFT);
            let floor = marker.y - WALL_ABOVE_FLOOR + LIFT;
            let foot = Vec3::new(anchor.x, floor, anchor.z);
            Footing {
                anchor,
                normal: out,
                descent: vec![TraceSegment {
                    from: anchor,
                    to: foot,
                    normal: out,
                }],
                foot,
                ceiling: floor + ROOM_HEIGHT,
            }
        }
        SiteMount::Ceiling => {
            let ceiling = marker.y + 0.25 - crate::lab::CEILING_PANEL_DROP - LIFT;
            let anchor = Vec3::new(marker.x, ceiling, marker.z);
            let corner = anchor - out * (CEILING_STANDOFF - LIFT);
            let floor = ceiling - ROOM_HEIGHT + 2.0 * LIFT;
            let foot = Vec3::new(corner.x, floor, corner.z);
            Footing {
                anchor,
                normal: Vec3::NEG_Y,
                descent: vec![
                    TraceSegment {
                        from: anchor,
                        to: corner,
                        normal: Vec3::NEG_Y,
                    },
                    TraceSegment {
                        from: corner,
                        to: foot,
                        normal: out,
                    },
                ],
                foot,
                ceiling,
            }
        }
    }
}

/// How each mount's tissue model sits on its site: on the floor below a floor
/// marker, flat against the wall, or hanging from the ceiling panel.
fn scene_frame(mount: SiteMount) -> Transform {
    match mount {
        SiteMount::Floor => Transform::from_xyz(0.0, -FLOOR_BELOW_MARKER, 0.0),
        SiteMount::Wall => {
            Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
                .with_translation(Vec3::NEG_Z * WALL_STANDOFF)
        }
        SiteMount::Ceiling => Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::PI))
            .with_translation(Vec3::Y * (0.25 - crate::lab::CEILING_PANEL_DROP)),
    }
}

/// How much bigger than the authored model each kind of tissue is drawn.
fn tissue_scale(role: SiteRole) -> f32 {
    match role {
        SiteRole::Core => 2.0,
        SiteRole::Supply | SiteRole::Joint => 1.5,
        SiteRole::Surface => 1.2,
    }
}

/// The drawn tissue as a sphere: (radius, height of its centre off the
/// surface), measured off the main mass of each GLB and scaled up.
fn tissue_bounds(role: SiteRole) -> (f32, f32) {
    let (radius, height) = match role {
        SiteRole::Core => (0.45, 0.27),
        SiteRole::Supply | SiteRole::Joint => (0.27, 0.17),
        SiteRole::Surface => (0.31, 0.055),
    };
    let scale = tissue_scale(role);
    (radius * scale, height * scale)
}

/// The drawn tissue as a sphere, `(centre, radius)`: what a spray has to
/// pass through to hit it, wherever it is mounted.
pub(crate) fn contact_sphere(site: &BlobSite, at: &Transform) -> (Vec3, f32) {
    (tissue_center(site, at), tissue_bounds(site.role).0)
}

fn tissue_center(site: &BlobSite, at: &Transform) -> Vec3 {
    let frame = scene_frame(site.mount);
    let normal = at.rotation * (frame.rotation * Vec3::Y);
    at.transform_point(frame.translation) + normal * tissue_bounds(site.role).1
}

/// The nearest point of the drawn tissue to `from`. Reach, occlusion and
/// blast distance are all measured to this, so a bigger mass is approachable
/// without widening anybody's reach.
pub(crate) fn tissue_point(site: &BlobSite, at: &Transform, from: Vec3) -> Vec3 {
    let center = tissue_center(site, at);
    let radius = tissue_bounds(site.role).0;
    let offset = from - center;
    if offset.length() <= radius {
        from
    } else {
        center + offset.normalize() * radius
    }
}

fn occluded<'a>(
    from: Vec3,
    to: Vec3,
    mut solids: impl Iterator<Item = (&'a Transform, &'a Solid)>,
) -> bool {
    solids.any(|(transform, solid)| {
        // A blast inside a bench or machine is not shielded by its own casing.
        let inside = (from - transform.translation)
            .abs()
            .cmple(solid.half_extents.abs())
            .all();
        !inside
            && crate::interaction::authority_segment_blocked(
                from,
                to,
                transform.translation,
                solid.half_extents,
            )
    })
}

/// The tissue point an actor at `from` can touch with `reach`, unoccluded.
pub(crate) fn reachable(
    from: Vec3,
    site: &BlobSite,
    at: &Transform,
    reach: f32,
    solids: &Query<(&Transform, &Solid)>,
) -> Option<Vec3> {
    let to = tissue_point(site, at, from);
    (crate::interaction::authority_target_in_reach(from, to, reach)
        && !occluded(from, to, solids.iter()))
    .then_some(to)
}

/// Whether a spill of `radius` at `from` lies against this tissue. A floor
/// spill reaches floor growth on the same deck; a film on a wall or ceiling
/// (`normal`) reaches growth on that same face where the two overlap. Either
/// way with nothing solid between.
fn spill_reaches(
    from: Vec3,
    radius: f32,
    normal: Option<Vec3>,
    site: &BlobSite,
    at: &Transform,
    solids: &Query<(&Transform, &Solid)>,
) -> bool {
    if radius <= 0.0 {
        return false;
    }
    let center = tissue_center(site, at);
    if let Some(normal) = normal {
        return site.mount != SiteMount::Floor
            && footing(at, site.mount).normal.dot(normal) > 0.7
            && center.distance(from) <= radius + tissue_bounds(site.role).0
            && !occluded(from + normal * 0.05, center, solids.iter());
    }
    if site.mount != SiteMount::Floor {
        return false;
    }
    let foot = footing(at, site.mount).foot;
    (foot.y - from.y).abs() <= 0.4
        && Vec2::new(center.x - from.x, center.z - from.z).length()
            <= radius + tissue_bounds(site.role).0
        && !occluded(from + Vec3::Y * 0.3, center, solids.iter())
}

/// A maintenance stair as lab.map builds it: twelve 0.3 m risers and 0.55 m
/// treads from the lower deck up to flush with the main floor. `low` is the
/// middle of the bottom riser, in XZ; `up` is the direction that climbs.
struct Stair {
    low: Vec2,
    up: Vec2,
}

const STAIR_STEPS: usize = 12;
const STAIR_RISE: f32 = 0.3;
const STAIR_TREAD: f32 = 0.55;
const LOWER_DECK: f32 = -3.6;
/// A trail walks at most this far on the flat to reach a stair; further and
/// it would cut through walls, so it stays unpainted instead.
const STAIR_REACH: f32 = 30.0;
/// North, south, west and east, checked against the map's step brushes by
/// `lab::tb_map`.
const STAIRS: [Stair; 4] = [
    Stair {
        low: Vec2::new(-40.1, -1.5),
        up: Vec2::NEG_Y,
    },
    Stair {
        low: Vec2::new(-40.1, 43.5),
        up: Vec2::Y,
    },
    Stair {
        low: Vec2::new(-102.0, 30.0),
        up: Vec2::NEG_X,
    },
    Stair {
        low: Vec2::new(6.0, 30.0),
        up: Vec2::X,
    },
];

/// Up every riser and across every tread, bottom to top, so paint follows
/// the steps instead of floating over them.
fn climb(stair: &Stair) -> Vec<TraceSegment> {
    let up = Vec3::new(stair.up.x, 0.0, stair.up.y);
    let at = |along: f32, y: f32| Vec3::new(stair.low.x, y, stair.low.y) + up * along;
    let mut path = Vec::with_capacity(STAIR_STEPS * 2);
    for step in 0..STAIR_STEPS {
        let along = step as f32 * STAIR_TREAD;
        let base = LOWER_DECK + step as f32 * STAIR_RISE + LIFT;
        path.push(TraceSegment {
            from: at(along - LIFT, base),
            to: at(along - LIFT, base + STAIR_RISE),
            normal: -up,
        });
        path.push(TraceSegment {
            from: at(along, base + STAIR_RISE),
            to: at(along + STAIR_TREAD, base + STAIR_RISE),
            normal: Vec3::Y,
        });
    }
    path
}

/// Across the floor to the nearest stair, up or down it, and on to `to`.
fn stair_route(from: Vec3, to: Vec3) -> Option<Vec<TraceSegment>> {
    let descending = from.y > to.y;
    let (low, high) = if descending { (to, from) } else { (from, to) };
    if (low.y - (LOWER_DECK + LIFT)).abs() > 0.2 || (high.y - LIFT).abs() > 0.2 {
        return None;
    }
    let (steps, detour) = STAIRS
        .iter()
        .map(|stair| {
            let steps = climb(stair);
            let detour = low.distance(steps[0].from) + steps[steps.len() - 1].to.distance(high);
            (steps, detour)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    if detour > STAIR_REACH {
        return None;
    }
    let bottom = steps[0].from;
    let top = steps[steps.len() - 1].to;
    let mut path = vec![TraceSegment {
        from: low,
        to: bottom,
        normal: Vec3::Y,
    }];
    path.extend(steps);
    path.push(TraceSegment {
        from: top,
        to: high,
        normal: Vec3::Y,
    });
    Some(if descending { reverse(path) } else { path })
}

/// Test access to the stair treads, so the map test can check them against
/// the real step brushes.
#[cfg(test)]
pub(crate) fn stair_treads() -> Vec<Vec<(Vec3, Vec3)>> {
    STAIRS
        .iter()
        .map(|stair| {
            climb(stair)
                .into_iter()
                .filter(|part| part.normal == Vec3::Y)
                .map(|part| (part.from, part.to))
                .collect()
        })
        .collect()
}

/// The painted trail from the parent site to this one, over whichever
/// surfaces join them: straight across a shared floor, wall or ceiling;
/// otherwise down the parent's wall, across the floor and up the child's. A
/// change of floor height climbs the nearest maintenance stair step by step.
fn connection(
    (parent, parent_mount): (&Transform, SiteMount),
    (child, child_mount): (&Transform, SiteMount),
) -> Vec<TraceSegment> {
    let from = footing(parent, parent_mount);
    let to = footing(child, child_mount);
    let flat = |a: &Footing, b: &Footing| {
        a.normal.dot(b.normal) > 0.99 && a.normal.dot(a.anchor - b.anchor).abs() < 0.1
    };
    if flat(&from, &to) {
        return vec![TraceSegment {
            from: from.anchor,
            to: to.anchor,
            normal: from.normal,
        }];
    }
    // Up a wall straight onto the ceiling the wall holds up.
    for (wall, ceiling, reversed) in [(&from, &to, false), (&to, &from, true)] {
        if parent_mount == child_mount
            || !matches!(
                (wall.normal.y.abs() < 0.5, ceiling.normal == Vec3::NEG_Y),
                (true, true)
            )
            || (wall.ceiling - ceiling.anchor.y).abs() > 0.2
        {
            continue;
        }
        let top = Vec3::new(wall.anchor.x, ceiling.anchor.y, wall.anchor.z);
        let mut path = vec![
            TraceSegment {
                from: wall.anchor,
                to: top,
                normal: wall.normal,
            },
            TraceSegment {
                from: top + wall.normal * LIFT,
                to: ceiling.anchor,
                normal: Vec3::NEG_Y,
            },
        ];
        if reversed {
            path = reverse(path);
        }
        return path;
    }
    let across = if (from.foot.y - to.foot.y).abs() > 0.5 {
        match stair_route(from.foot, to.foot) {
            Some(route) => route,
            None => return Vec::new(),
        }
    } else {
        vec![TraceSegment {
            from: from.foot,
            to: to.foot,
            normal: Vec3::Y,
        }]
    };
    let mut path = from.descent;
    path.extend(across);
    path.extend(reverse(to.descent));
    path.retain(|part| part.from.distance(part.to) > 0.01);
    path
}

/// A visible vein can be several metres from the site that owns its mesh.
pub(crate) fn trace_contains(
    site: &BlobSite,
    at: &Transform,
    parent: &BlobSite,
    parent_at: &Transform,
    hit: Vec3,
) -> bool {
    if site.grown == 0 || site.stage == BlobVisualStage::Dormant {
        return false;
    }
    let route = connection((parent_at, parent.mount), (at, site.mount));
    let length: f32 = route.iter().map(|part| part.from.distance(part.to)).sum();
    let mut remaining = length * f32::from(site.grown) / f32::from(GROWN);
    for part in route {
        let segment = part.to - part.from;
        let length_squared = segment.length_squared();
        if length_squared < 0.0001 {
            continue;
        }
        let metres = length_squared.sqrt();
        let end = (remaining / metres).min(1.0);
        let closest = ((hit - part.from).dot(segment) / length_squared).clamp(0.0, end);
        if hit.distance_squared(part.from + closest * segment) <= 1.7_f32.powi(2) {
            return true;
        }
        remaining -= metres;
        if remaining <= 0.0 {
            break;
        }
    }
    false
}

fn reverse(path: Vec<TraceSegment>) -> Vec<TraceSegment> {
    path.into_iter()
        .rev()
        .map(|part| TraceSegment {
            from: part.to,
            to: part.from,
            normal: part.normal,
        })
        .collect()
}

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
    all_sites: Query<(&BlobSite, &Transform), Without<BlobTracePiece>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, site, root) in &added {
        // Painted from the parent's replicated position. If the parent has not
        // reached this peer yet, dress next frame rather than paint nothing.
        let parent_root = match site.parent {
            None => None,
            Some(parent) => match all_sites
                .iter()
                .find(|(other, _)| other.campaign == site.campaign && other.index == parent)
            {
                Some((parent, at)) => Some((*at, parent.mount)),
                None => continue,
            },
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
        let scene_transform =
            scene_frame(site.mount).with_scale(Vec3::splat(tissue_scale(site.role)));
        commands.spawn((
            BlobSceneVisual,
            WorldAssetRoot(scene),
            scene_transform,
            BlobVisualMotion {
                stage: site.stage,
                // Already dead when this peer first sees it: no collapse replay.
                age: if site.stage == BlobVisualStage::Spent {
                    COLLAPSE_SECONDS
                } else {
                    0.0
                },
                phase: f32::from(site.index) * 0.87,
                base: scene_transform,
                kick: None,
                dying_from: 0.0,
                flame_clock: 0.0,
            },
            if site.stage == BlobVisualStage::Dormant || site.stage == BlobVisualStage::Spent {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            },
            ChildOf(entity),
        ));
        let size = tissue_scale(site.role);
        let flat = scene_transform.rotation * Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        // Chemistry and fire leave the tissue stained and charred.
        {
            let mut material = materials
                .get(&assets.pool_materials[0])
                .expect("Blob pool material")
                .clone();
            material.base_color = Color::srgba(0.16, 0.12, 0.07, 0.0);
            let normal = scene_transform.rotation * Vec3::Y;
            let (radius, height) = tissue_bounds(site.role);
            commands.spawn((
                Name::new("Blob seared tissue"),
                BlobSearMark { opacity: 0.0 },
                Mesh3d(assets.pool_mesh.clone()),
                MeshMaterial3d(materials.add(material)),
                Transform::from_translation(scene_transform.translation + normal * (height * 0.6))
                    .with_rotation(flat)
                    .with_scale(Vec3::new(radius / 1.1, radius / 1.1, 1.0)),
                Visibility::Hidden,
                ChildOf(entity),
            ));
        }
        if site.role == SiteRole::Core {
            let mut material = materials
                .get(&assets.pool_materials[1])
                .expect("Blob pool material")
                .clone();
            material.base_color = Color::srgba(0.86, 0.42, 0.40, 0.0);
            material.emissive = LinearRgba::rgb(0.35, 0.06, 0.05);
            let foot = footing(root, site.mount).foot;
            let floor = root.rotation.inverse() * (foot + Vec3::Y * 0.012 - root.translation);
            commands.spawn((
                Name::new("Blob core warning"),
                BlobWarningCue {
                    opacity: 0.0,
                    flash: 0.0,
                },
                Mesh3d(assets.pool_mesh.clone()),
                MeshMaterial3d(materials.add(material)),
                // The pool mesh is 2.2 m across; the cue spans the attack.
                Transform::from_translation(floor)
                    .with_rotation(
                        root.rotation.inverse()
                            * Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
                    )
                    .with_scale(Vec3::new(
                        CORE_ATTACK_METRES / 1.1,
                        CORE_ATTACK_METRES / 1.1,
                        1.0,
                    )),
                Visibility::Hidden,
                ChildOf(entity),
            ));
        }
        // Keep structural damage in the same pixel-painted surface language
        // as the surrounding infestation. The marks are local to this site,
        // persist when its sheath regrows, and fade with the supplied tissue.
        if matches!(
            site.role,
            SiteRole::Core | SiteRole::Joint | SiteRole::Supply
        ) {
            let marks = if site.role == SiteRole::Core { 2 } else { 1 };
            let normal = scene_transform.rotation * Vec3::Y;
            for hit in 1..=marks {
                let mut material = materials
                    .get(&assets.pool_materials[1])
                    .expect("Blob pool material")
                    .clone();
                material.base_color = Color::srgba(0.72, 0.79, 0.52, 0.0);
                let material = materials.add(material);
                let side = if hit == 1 { -0.43 } else { 0.43 } * size;
                let base = Transform::from_translation(
                    scene_transform.translation
                        + scene_transform.rotation * Vec3::X * side
                        + normal * 0.014,
                )
                .with_rotation(flat)
                .with_scale(Vec3::new(0.18 * size, 0.18 * size, 1.0));
                commands.spawn((
                    Name::new(format!("Blob structural wound {hit}")),
                    BlobRuptureMark {
                        hit,
                        opacity: 0.0,
                        stage: site.stage,
                        age: 0.0,
                        fading_from: 0.0,
                    },
                    Mesh3d(assets.pool_mesh.clone()),
                    MeshMaterial3d(material),
                    base,
                    Visibility::Hidden,
                    ChildOf(entity),
                ));
            }
        }
        // Pools are pixel art on the station surface, not extra 3D masses.
        {
            let normal = scene_transform.rotation * Vec3::Y;
            let base = Transform::from_translation(scene_transform.translation + normal * 0.008)
                .with_rotation(flat)
                .with_scale(Vec3::new(size, size, 1.0));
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
        let route: Vec<(TraceSegment, u8)> = parent_root
            .map(|(from, mount)| connection((&from, mount), (root, site.mount)))
            .unwrap_or_default()
            .into_iter()
            .map(|part| (part, 0))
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
            // Pieces are children of a site that may itself be turned to face
            // its wall, so everything is placed in the site's own frame.
            let inverse = root.rotation.inverse();
            let rotation = inverse * Quat::from_mat3(&Mat3::from_cols(tangent, side, part.normal));
            let hidden = matches!(
                site.stage,
                BlobVisualStage::Dormant | BlobVisualStage::Spent
            );
            for tile in 0..count {
                // The connecting vein: one continuous strip down the middle,
                // overlapping its neighbours, that creeps out from the parent
                // and never shrinks with spread.
                {
                    let length = (cell * 1.35).min(distance);
                    let along =
                        ((tile as f32 + 0.5) * cell).clamp(length * 0.5, distance - length * 0.5);
                    let base = Transform::from_translation(
                        inverse
                            * (part.from + tangent * along + part.normal * 0.009
                                - root.translation),
                    )
                    .with_rotation(rotation)
                    .with_scale(Vec3::new(length, 0.5 / 1.6, 1.0));
                    commands.spawn((
                        BlobTracePiece {
                            pool: false,
                            spread: 1.0,
                            layer: 0,
                            opacity: if hidden { 0.0 } else { 1.0 },
                            start: (walked + distance * tile as f32 / count as f32) / total,
                            end: (walked + distance * (tile + 1) as f32 / count as f32) / total,
                            tangent: inverse * tangent,
                            base,
                            stage: site.stage,
                            age: 0.0,
                        },
                        Mesh3d(assets.trace_mesh.clone()),
                        MeshMaterial3d(
                            trace_materials[(usize::from(site.index) + tile) % 4].clone(),
                        ),
                        base,
                        if hidden {
                            Visibility::Hidden
                        } else {
                            Visibility::Inherited
                        },
                        ChildOf(entity),
                    ));
                }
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
                        inverse
                            * (part.from + tangent * along + side * lateral + part.normal * 0.006
                                - root.translation),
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
}

/// Peek before `get_mut`: reaching for it at all dirties the asset, which
/// re-prepares the material and re-specializes every mesh using it. Done every
/// frame for every piece, that cost grew with the infestation.
fn set_alpha(
    materials: &mut Assets<StandardMaterial>,
    handle: &Handle<StandardMaterial>,
    alpha: f32,
) {
    if materials
        .get(handle)
        .is_some_and(|m| m.base_color.alpha() != alpha)
    {
        if let Some(mut material) = materials.get_mut(handle) {
            material.base_color.set_alpha(alpha);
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
        set_alpha(&mut materials, &material.0, piece.opacity);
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
            _ => f32::from(site.grown) / f32::from(GROWN),
        };
        let fraction = ((revealed - piece.start) / (piece.end - piece.start)).clamp(0.0, 1.0);
        let target_spread = spread_extent(site.spread, piece.layer);
        piece.spread += (target_spread - piece.spread) * (dt * 0.8).min(1.0);
        // The vein keeps its length and only thickens as the area matures.
        let spread = if piece.pool {
            piece.spread
        } else {
            0.6 + 0.4 * piece.spread
        };
        *visibility = if fraction < 0.01 || piece.spread < 0.005 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        *transform = piece.base;
        transform.translation -= piece.tangent * (piece.base.scale.x * (1.0 - fraction) * 0.5);
        transform.scale.x *= fraction * if piece.pool { spread } else { 1.0 };
        transform.scale.y *= spread;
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

/// Small painted wounds communicate committed melee progress at the target.
/// Like the main traces, these are client-side children of replicated state.
fn animate_rupture_marks(
    time: Res<Time>,
    sites: Query<&BlobSite>,
    mut marks: Query<(
        &ChildOf,
        &mut BlobRuptureMark,
        &MeshMaterial3d<StandardMaterial>,
        &mut Visibility,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.1);
    for (parent, mut mark, material, mut visibility) in &mut marks {
        let Ok(site) = sites.get(parent.parent()) else {
            continue;
        };
        let dying = matches!(
            site.stage,
            BlobVisualStage::Withering | BlobVisualStage::Spent
        );
        if mark.stage != site.stage {
            let was_dying = matches!(
                mark.stage,
                BlobVisualStage::Withering | BlobVisualStage::Spent
            );
            if dying && !was_dying {
                mark.age = 0.0;
                mark.fading_from = mark.opacity;
            }
            mark.stage = site.stage;
        }
        mark.opacity = if dying {
            mark.age += dt;
            mark.fading_from * (1.0 - mark.age / 8.0).max(0.0)
        } else if site.stage != BlobVisualStage::Dormant && site.rupture >= mark.hit {
            (mark.opacity + dt * 4.0).min(0.86)
        } else {
            (mark.opacity - dt * 4.0).max(0.0)
        };
        set_alpha(&mut materials, &material.0, mark.opacity);
        *visibility = if mark.opacity > 0.01 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

/// Client-side tissue motion only. The parent BlobSite remains the stationary,
/// replicated authority target for interaction, chemistry, and melee validation.
#[allow(clippy::type_complexity)]
fn animate_sites(
    time: Res<Time>,
    sites: Query<(&BlobSite, &GlobalTransform)>,
    mut visuals: Query<
        (
            &ChildOf,
            &mut Transform,
            &mut Visibility,
            &mut BlobVisualMotion,
        ),
        With<BlobSceneVisual>,
    >,
    mut sprays: Option<ResMut<Messages<crate::fx::TissueSpray>>>,
) {
    let dt = time.delta_secs().min(0.1);
    for (parent, mut transform, mut visibility, mut motion) in &mut visuals {
        let Ok((site, root)) = sites.get(parent.parent()) else {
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
        let alive = !matches!(
            site.stage,
            BlobVisualStage::Dormant | BlobVisualStage::Withering | BlobVisualStage::Spent
        );
        let warning = alive && site.warning && site.role == SiteRole::Core;
        // A severed branch stops pumping the moment it is cut.
        let beat = if !alive {
            0.0
        } else if warning {
            // An attack warning has a rapid double beat before the core lashes.
            0.5 + 0.5 * (t * 18.0 + phase).sin()
        } else {
            0.5 + 0.5 * (t * 4.2 + phase).sin()
        };
        // Timed stages follow the authority's own clock.
        let progress = f32::from(site.phase) / f32::from(GROWN);
        let collapse = (t / COLLAPSE_SECONDS).clamp(0.0, 1.0);
        let mut growth = match site.stage {
            BlobVisualStage::Dormant => 0.05,
            // A short rupture swell, then the mass slumps away.
            BlobVisualStage::Spent if collapse < 0.15 => {
                motion.dying_from * (1.0 + 0.25 * collapse / 0.15)
            }
            BlobVisualStage::Spent => motion.dying_from * 1.25 * (1.0 - (collapse - 0.15) / 0.85),
            BlobVisualStage::Budding => {
                let progress = f32::from(site.grown) / f32::from(GROWN);
                0.16 + 0.84 * progress * progress * (3.0 - 2.0 * progress)
            }
            BlobVisualStage::Open => 0.69,
            BlobVisualStage::Recovering => 0.69 + 0.31 * progress,
            BlobVisualStage::Withering => (1.0 - 0.85 * progress).max(0.15),
            BlobVisualStage::Active => 1.0,
        };
        if warning {
            // Drawn tight before it lashes.
            growth *= 0.9;
        }
        let burn = f32::from(site.burn.min(4)) / 4.0;
        if alive && burn > 0.0 {
            // Burning tissue convulses.
            growth *= 1.0 - 0.14 * burn * (t * 13.0 + phase).sin().abs();
        }
        if site.stage != BlobVisualStage::Spent {
            motion.dying_from = growth;
        }
        let wanted = if site.stage == BlobVisualStage::Dormant
            || (site.stage == BlobVisualStage::Spent && collapse >= 1.0)
        {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *visibility != wanted {
            *visibility = wanted;
        }

        let size = tissue_scale(site.role);
        let (_, height) = tissue_bounds(site.role);
        let normal = motion.base.rotation * Vec3::Y;
        let mut offset = Vec3::ZERO;
        let mut squash = 1.0;
        let mut spasm = 0.0;
        if let Some(kick) = motion.kick.as_mut() {
            kick.age += dt;
        }
        if let Some(kick) = motion.kick {
            let e = kick.envelope() * kick.strength.clamp(0.5, 1.5);
            let shake = (kick.age * 55.0).sin();
            match kick.kind {
                BlobReactionKind::ProtectedPunch => {
                    offset = kick.direction * 0.07 * size * e;
                    squash = 1.0 - 0.22 * e;
                    spasm = 0.09 * e * shake;
                }
                BlobReactionKind::ExposedPunch => {
                    offset = kick.direction * 0.12 * size * e;
                    squash = 1.0 - 0.3 * e;
                    spasm = 0.05 * e * shake;
                }
                BlobReactionKind::Cleaned => squash = 1.0 - 0.25 * e,
                BlobReactionKind::Corroded => {
                    squash = 1.0 - 0.1 * e;
                    spasm = 0.05 * e * (kick.age * 30.0).sin();
                }
                BlobReactionKind::Ignited => {
                    squash = 1.0 - 0.3 * e * (kick.age * 25.0).sin().abs();
                }
                BlobReactionKind::Scorched => {
                    offset = kick.direction * 0.08 * size * e;
                    squash = 1.0 - 0.15 * e;
                }
                BlobReactionKind::Ruptured => squash = 1.0 + 0.2 * e,
                BlobReactionKind::CorePulse => squash = 1.0 + 0.35 * e,
            }
            if kick.age >= kick.seconds() {
                motion.kick = None;
            }
        }
        // Flames lick off burning tissue, at the shared particle budget.
        if alive && burn > 0.0 {
            motion.flame_clock += dt;
            let every = 0.22 / (0.5 + burn);
            if motion.flame_clock >= every {
                motion.flame_clock = 0.0;
                if let Some(sprays) = sprays.as_mut() {
                    sprays.write(crate::fx::TissueSpray {
                        at: root.transform_point(motion.base.translation + normal * height),
                        direction: Vec3::Y,
                        kind: crate::fx::SprayKind::Flame,
                        strength: size * (0.5 + burn),
                    });
                }
            }
        }

        let (breath, sway) = match site.role {
            SiteRole::Core => (0.10 * beat, 0.012),
            SiteRole::Supply => (0.07 * beat, 0.018),
            SiteRole::Joint => (0.055 * beat, 0.026),
            SiteRole::Surface => (0.035 * beat, 0.009),
        };
        // A dent flattens against the surface and bulges sideways; a swell
        // grows all round.
        let spread = if squash < 1.0 {
            1.0 + (1.0 - squash) * 0.5
        } else {
            squash
        };
        transform.translation =
            motion.base.translation + normal * (0.018 * size * beat * growth) + offset;
        transform.rotation =
            motion.base.rotation * Quat::from_rotation_y(sway * (t * 2.3 + phase).sin());
        let collapsing = if site.stage == BlobVisualStage::Spent {
            1.0 - 0.6 * collapse
        } else {
            1.0
        };
        transform.scale = motion.base.scale
            * Vec3::new(
                growth * (1.0 + breath * 0.5) * spread,
                growth * (1.0 + breath) * squash * (1.0 + spasm) * collapsing,
                growth * (1.0 - breath * 0.28) * spread,
            );
    }
}

/// Plays a confirmed outcome on this peer: the tissue's own reaction, and
/// what comes off it.
fn receive_reactions(
    mut reactions: MessageReader<BlobReaction>,
    sites: Query<(&BlobSite, &GlobalTransform, &Children)>,
    mut visuals: Query<&mut BlobVisualMotion>,
    mut cues: Query<&mut BlobWarningCue>,
    mut sprays: Option<ResMut<Messages<crate::fx::TissueSpray>>>,
) {
    use crate::fx::SprayKind;
    for reaction in reactions.read() {
        let Ok((site, root, children)) = sites.get(reaction.target) else {
            continue;
        };
        let root = root.compute_transform();
        let local = root.rotation.inverse() * reaction.direction.normalize_or_zero();
        for child in children.iter() {
            if let Ok(mut motion) = visuals.get_mut(child) {
                motion.kick = Some(Kick {
                    kind: reaction.kind,
                    age: 0.0,
                    direction: local,
                    strength: reaction.strength,
                });
            }
            if reaction.kind == BlobReactionKind::CorePulse {
                if let Ok(mut cue) = cues.get_mut(child) {
                    cue.flash = 1.0;
                }
            }
        }
        let center = tissue_center(site, &root);
        let size = tissue_scale(site.role);
        let sprays_for: &[(SprayKind, f32)] = match reaction.kind {
            BlobReactionKind::ExposedPunch => &[(SprayKind::Fluid, 1.0)],
            BlobReactionKind::Corroded => &[(SprayKind::Fragments, 1.0)],
            BlobReactionKind::Ignited => &[(SprayKind::Flame, 3.0)],
            BlobReactionKind::Scorched => &[(SprayKind::Fragments, 0.6)],
            BlobReactionKind::Ruptured => &[(SprayKind::Burst, 1.0), (SprayKind::Fluid, 1.4)],
            _ => &[],
        };
        let Some(sprays) = sprays.as_mut() else {
            continue;
        };
        for &(kind, weight) in sprays_for {
            sprays.write(crate::fx::TissueSpray {
                // Out of the side that was hit.
                at: center
                    - reaction.direction.normalize_or_zero() * tissue_bounds(site.role).0 * 0.6,
                direction: reaction.direction,
                kind,
                strength: weight * size.sqrt() * reaction.strength.clamp(0.5, 2.0),
            });
        }
    }
}

/// Stain and char: how much of the tissue chemistry and fire have eaten.
fn animate_sear_marks(
    time: Res<Time>,
    sites: Query<&BlobSite>,
    mut marks: Query<(
        &ChildOf,
        &mut BlobSearMark,
        &MeshMaterial3d<StandardMaterial>,
        &mut Visibility,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.1);
    for (parent, mut mark, material, mut visibility) in &mut marks {
        let Ok(site) = sites.get(parent.parent()) else {
            continue;
        };
        let target = match site.stage {
            BlobVisualStage::Dormant | BlobVisualStage::Spent | BlobVisualStage::Withering => 0.0,
            _ => (f32::from(site.seared.min(10)) / 10.0 * 0.8).max(if site.burn > 0 {
                0.3
            } else {
                0.0
            }),
        };
        let rate = if target > mark.opacity {
            1.5
        } else {
            1.0 / 8.0
        };
        mark.opacity += (target - mark.opacity).clamp(-rate * dt, rate * dt);
        set_alpha(&mut materials, &material.0, mark.opacity);
        let wanted = if mark.opacity > 0.01 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// The core's attack radius, drawn on the floor while it builds up, flashed
/// when it lashes, and gone the moment treatment interrupts it.
fn animate_warning_cue(
    time: Res<Time>,
    sites: Query<&BlobSite>,
    mut cues: Query<(
        &ChildOf,
        &mut BlobWarningCue,
        &MeshMaterial3d<StandardMaterial>,
        &mut Transform,
        &mut Visibility,
    )>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.1);
    let now = time.elapsed_secs();
    for (parent, mut cue, material, mut transform, mut visibility) in &mut cues {
        let Ok(site) = sites.get(parent.parent()) else {
            continue;
        };
        let warning = site.warning && site.stage == BlobVisualStage::Active;
        let target = if warning {
            0.3 + 0.2 * (0.5 + 0.5 * (now * 18.0).sin())
        } else {
            0.0
        };
        cue.opacity += (target - cue.opacity).clamp(-6.0 * dt, 6.0 * dt);
        cue.flash = (cue.flash - dt * 2.0).max(0.0);
        let alpha = (cue.opacity + 0.6 * cue.flash).min(0.9);
        set_alpha(&mut materials, &material.0, alpha);
        let across = CORE_ATTACK_METRES / 1.1 * (1.0 + 0.12 * cue.flash);
        transform.scale = Vec3::new(across, across, 1.0);
        let wanted = if alpha > 0.01 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script() -> BlobScript {
        ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap()
    }

    fn at(script: &BlobScript, id: &str) -> usize {
        script.sites.iter().position(|site| site.id == id).unwrap()
    }

    /// A run grown from the lower-tunnel spawn, the tree most tests use.
    fn tunnel_run(script: &BlobScript) -> BlobRun {
        BlobRun::new(script, at(script, "a_core")).unwrap()
    }

    #[test]
    fn authored_front_is_a_finite_connected_tree_with_nonconducting_surface_leaves() {
        script().validate().unwrap();
    }

    #[test]
    fn infestation_ages_while_established_survives_reload_and_stops_when_cut() {
        let script = script();
        let mut run = tunnel_run(&script);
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
                    parent: None,
                    role: SiteRole::Core,
                    mount: SiteMount::Floor,
                    stage: BlobVisualStage::Active,
                    rupture: 0,
                    warning: false,
                    spread: 3,
                    grown: GROWN,
                    burn: 0,
                    phase: 0,
                    seared: 0,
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
    fn painted_rupture_survives_sheath_recovery_and_fades_when_branch_dies() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<Assets<StandardMaterial>>()
            .add_systems(Update, animate_rupture_marks);
        let site = app
            .world_mut()
            .spawn(BlobSite {
                campaign: 1,
                index: 0,
                parent: None,
                role: SiteRole::Joint,
                mount: SiteMount::Floor,
                stage: BlobVisualStage::Active,
                rupture: 0,
                warning: false,
                spread: 0,
                grown: GROWN,
                burn: 0,
                phase: 0,
                seared: 0,
            })
            .id();
        let material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgba(0.72, 0.79, 0.52, 0.0),
                alpha_mode: AlphaMode::Blend,
                ..default()
            });
        let mark = app
            .world_mut()
            .spawn((
                ChildOf(site),
                BlobRuptureMark {
                    hit: 1,
                    opacity: 0.0,
                    stage: BlobVisualStage::Active,
                    age: 0.0,
                    fading_from: 0.0,
                },
                MeshMaterial3d(material.clone()),
                Visibility::Hidden,
            ))
            .id();
        let tick = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            app.update();
        };
        tick(&mut app);
        assert_eq!(
            *app.world().get::<Visibility>(mark).unwrap(),
            Visibility::Hidden
        );
        app.world_mut().get_mut::<BlobSite>(site).unwrap().rupture = 1;
        for _ in 0..3 {
            tick(&mut app);
        }
        let visible = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(&material)
            .unwrap()
            .base_color
            .alpha();
        assert!(visible > 0.8);
        app.world_mut().get_mut::<BlobSite>(site).unwrap().stage = BlobVisualStage::Recovering;
        tick(&mut app);
        assert_eq!(
            *app.world().get::<Visibility>(mark).unwrap(),
            Visibility::Inherited
        );
        app.world_mut().get_mut::<BlobSite>(site).unwrap().stage = BlobVisualStage::Withering;
        for _ in 0..40 {
            tick(&mut app);
        }
        let halfway = app.world().get::<BlobRuptureMark>(mark).unwrap().opacity;
        assert!(halfway > 0.4 && halfway < 0.45);
        app.world_mut().get_mut::<BlobSite>(site).unwrap().stage = BlobVisualStage::Spent;
        tick(&mut app);
        assert!(app.world().get::<BlobRuptureMark>(mark).unwrap().opacity < halfway);
        for _ in 0..40 {
            tick(&mut app);
        }
        assert_eq!(
            *app.world().get::<Visibility>(mark).unwrap(),
            Visibility::Hidden
        );
    }

    #[test]
    fn a_connection_climbs_walls_and_ceilings() {
        let floor = |x: f32, y: f32, z: f32| (Transform::from_xyz(x, y, z), SiteMount::Floor);
        // A wall 0.225 m behind the marker, facing +Z, like lab.map's.
        let wall = (
            Transform::from_xyz(0.0, 1.75, 5.0).with_rotation(Quat::from_rotation_y(0.0)),
            SiteMount::Wall,
        );
        let ceiling = (Transform::from_xyz(4.0, 2.75, 5.2), SiteMount::Ceiling);
        fn on(site: &(Transform, SiteMount)) -> (&Transform, SiteMount) {
            (&site.0, site.1)
        }

        let flat = connection(on(&floor(0.0, 1.0, 0.0)), on(&floor(0.0, 1.0, 10.0)));
        assert_eq!(flat.len(), 1);
        assert!(flat[0].from.y.abs() < 0.02, "painted on the floor");
        assert_eq!(flat[0].normal, Vec3::Y);

        let up = connection(on(&floor(0.0, 1.0, 12.0)), on(&wall));
        assert_eq!(up.last().unwrap().normal, Vec3::Z, "ends climbing the wall");
        assert!((up.last().unwrap().to.y - 1.75).abs() < 0.02);

        let over = connection(on(&wall), on(&ceiling));
        assert_eq!(over.len(), 2, "straight up the wall and across the ceiling");
        assert_eq!(over[1].normal, Vec3::NEG_Y);

        let down = connection(on(&ceiling), on(&floor(8.0, 1.0, 12.0)));
        assert_eq!(down[0].normal, Vec3::NEG_Y);
        assert_eq!(down[1].normal, Vec3::Z, "back down the wall it clings to");
        assert_eq!(down[2].normal, Vec3::Y);

        // Every piece joins the last: no gaps in the painted line.
        for path in [&up, &over, &down] {
            for pair in path.windows(2) {
                assert!(pair[0].to.distance(pair[1].from) < 0.05, "{path:?}");
            }
        }

        // No stair anywhere near: nothing painted rather than a line through walls.
        assert!(connection(on(&floor(0.0, -2.6, 40.0)), on(&floor(0.0, 1.0, 52.5))).is_empty());
    }

    #[test]
    fn a_connection_between_decks_climbs_every_step_of_the_stair() {
        fn on(site: &(Transform, SiteMount)) -> (&Transform, SiteMount) {
            (&site.0, site.1)
        }
        // lab.map's a_tunnel (lower deck) and a_rim (main floor), either side
        // of the south stair.
        let tunnel = (Transform::from_xyz(-40.1, -2.6, 40.0), SiteMount::Floor);
        let rim = (Transform::from_xyz(-40.1, 1.0, 52.5), SiteMount::Floor);
        for (from, to) in [(&tunnel, &rim), (&rim, &tunnel)] {
            let path = connection(on(from), on(to));
            let treads: Vec<_> = path
                .iter()
                .filter(|part| part.normal == Vec3::Y && (part.from.y - part.to.y).abs() < 0.001)
                .filter(|part| part.from.z > 43.4 && part.to.z < 50.2)
                .collect();
            let risers = path.iter().filter(|part| part.normal.y == 0.0).count();
            assert_eq!(risers, STAIR_STEPS, "one painted face per riser");
            assert!(treads.len() >= STAIR_STEPS - 1);
            for tread in treads {
                // Every tread sits on a step top, never floating between them.
                let step = (tread.from.y - LIFT - LOWER_DECK) / STAIR_RISE;
                assert!((step - step.round()).abs() < 0.01, "{tread:?}");
            }
            for pair in path.windows(2) {
                assert!(pair[0].to.distance(pair[1].from) < 0.05, "{pair:?}");
            }
            assert!((path[0].from.y - from.0.translation.y + FLOOR_BELOW_MARKER).abs() < 0.02);
        }
    }

    #[test]
    fn each_spawn_grows_only_its_own_tree() {
        let script = script();
        let cores = script.cores();
        assert_eq!(cores.len(), 4, "four spawns");
        for &core in &cores {
            let run = BlobRun::new(&script, core).unwrap();
            for (index, state) in run.sites.iter().enumerate() {
                if !run.in_play(&script, index) {
                    assert_eq!(
                        state.stage,
                        SiteStage::Dormant,
                        "{}",
                        script.sites[index].id
                    );
                }
            }
            assert_eq!(run.sites[core].stage, SiteStage::Active);
        }
        let mut run = tunnel_run(&script);
        for _ in 0..200 {
            run.tick(&script, script.growth_seconds);
        }
        for (index, state) in run.sites.iter().enumerate() {
            if !run.in_play(&script, index) {
                assert_eq!(state.stage, SiteStage::Dormant, "other trees never grow");
            }
        }
    }

    #[test]
    fn every_spawn_crosses_a_public_hallway_before_any_department() {
        let script = script();
        let map = include_str!("../../assets/maps/lab.map");
        for core in script.cores() {
            let tree: Vec<usize> = (0..script.sites.len())
                .filter(|&index| script.root_of(index) == core)
                .collect();
            let infests: Vec<usize> = tree
                .iter()
                .copied()
                .filter(|&index| script.sites[index].infests.is_some())
                .collect();
            assert!(
                infests.len() >= 2,
                "{} threatens too few departments",
                script.sites[core].id
            );
            for index in infests {
                // Walk back to the core: a department is only ever reached after
                // crossing one of the public maintenance entrances.
                let mut cursor = script.parent_index(index);
                let mut crossed_public = false;
                while let Some(up) = cursor {
                    crossed_public |= script.sites[up]
                        .door_bridge
                        .as_deref()
                        .is_some_and(|bridge| bridge.ends_with("_hall.maintenance"));
                    cursor = script.parent_index(up);
                }
                assert!(
                    crossed_public,
                    "{} reaches a department without crossing a public hallway",
                    script.sites[index].id
                );
            }
            for &index in &tree {
                if let Some(bridge) = &script.sites[index].door_bridge {
                    assert!(
                        map.contains(&format!("\"bridge_id\" \"{bridge}\"")),
                        "{} names door `{bridge}`, which the map does not have",
                        script.sites[index].id
                    );
                }
            }
        }
    }

    #[test]
    fn suppressant_alone_cannot_sever_but_opened_joint_strikes_disconnect_a_branch() {
        let script = script();
        let mut run = tunnel_run(&script);
        let joint = at(&script, "a_feed");
        let child = at(&script, "a_tunnel");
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
        let mut run = tunnel_run(&script);
        let leaf = at(&script, "a_botany_1");
        let joint = at(&script, "a_botany");
        run.sites[joint].stage = SiteStage::Active;
        run.sites[leaf].stage = SiteStage::Active;
        assert!(run.suppress(&script, leaf));
        assert_eq!(run.sites[leaf].stage, SiteStage::Spent);
        assert_eq!(run.sites[joint].stage, SiteStage::Active);
    }

    #[test]
    fn interior_growth_waits_for_the_real_airlock_to_open() {
        let script = script();
        let mut run = tunnel_run(&script);
        let inside = at(&script, "a_botany");
        for (index, site) in run.sites.iter_mut().enumerate() {
            if index != inside && script.root_of(index) == run.core {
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
    fn a_blob_beside_another_arc_spawns_clear_of_its_sites() {
        let script = script();
        let spots = CrisisSpots::authored();
        let claims = crate::arc::director::claims(&spots, None, None, None);
        let id = |core: usize| script.sites[core].id.as_str();
        let beside_cult: Vec<_> = clear_cores(&script, &spots, &[AntagId::Cult], &claims)
            .into_iter()
            .map(id)
            .collect();
        assert_eq!(beside_cult, ["b_core", "c_core", "d_core"]);
        assert_eq!(
            clear_cores(&script, &spots, &[], &claims).len(),
            4,
            "alone, any spawn"
        );
    }

    #[test]
    fn only_budding_through_a_department_door_is_a_breach() {
        let script = script();
        let mut run = tunnel_run(&script);
        let budding = SiteStage::Budding {
            left: script.bud_seconds,
        };
        // A maintenance door onto a public hallway is not a department.
        run.sites[at(&script, "a_gate")].stage = budding;
        assert!(!run.breaching(&script));
        run.sites[at(&script, "a_botany")].stage = budding;
        assert!(run.breaching(&script));
        run.sites[at(&script, "a_botany")].stage = SiteStage::Active;
        assert!(
            !run.breaching(&script),
            "an established foothold is not urgent"
        );
    }

    #[test]
    fn growth_never_uses_a_cut_parent() {
        let script = script();
        let mut run = tunnel_run(&script);
        for id in ["a_tunnel", "a_rim", "a_ring", "a_gate", "a_hall1"] {
            run.sites[at(&script, id)].stage = SiteStage::Active;
        }
        let cut = at(&script, "a_hall1");
        run.suppress(&script, cut);
        for _ in 0..script.joint_strikes {
            run.strike(&script, cut);
        }
        for _ in 0..10 {
            run.tick(&script, script.growth_seconds);
        }
        for id in ["a_botany", "a_hall2"] {
            assert_eq!(run.sites[at(&script, id)].stage, SiteStage::Dormant, "{id}");
        }
        assert!(
            run.sites
                .iter()
                .filter(|site| matches!(site.stage, SiteStage::Budding { .. }))
                .count()
                <= 1,
            "growth telegraphs one site at a time"
        );
    }

    #[test]
    fn core_requires_both_opening_and_committed_strikes() {
        let script = script();
        let mut run = tunnel_run(&script);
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
        let mut run = tunnel_run(&script);
        let joint = at(&script, "a_feed");
        run.suppress(&script, joint);
        run.strike(&script, joint);
        run.tick(&script, 2.0);
        let saved = ron::to_string(&run).unwrap();
        assert_eq!(ron::from_str::<BlobRun>(&saved).unwrap(), run);
    }

    // -- Discovery: reported by whoever sees it, as a hint ------------------

    fn sighting_app() -> App {
        let script = script();
        let mut spots = CrisisSpots::default();
        for (index, site) in script.sites.iter().enumerate() {
            spots.insert(
                site.spot.clone(),
                Transform::from_xyz(index as f32 * 30.0, 0.0, 0.0),
            );
        }
        let mut campaign = Campaign::new(AntagId::Blob, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().lifecycle = crate::arc::ArcLifecycle::Module;
        let progress = BlobProgress {
            campaign: Some(campaign.sole().id),
            run: Some(tunnel_run(&script)),
            ..default()
        };
        let mut app = App::new();
        app.insert_resource(threat::Authored(script))
            .insert_resource(spots)
            .insert_resource(campaign)
            .insert_resource(progress)
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .add_systems(Update, report_sightings);
        app
    }

    fn step(app: &mut App, seconds: f32) {
        for _ in 0..(seconds / 0.25) as usize {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.25));
            app.update();
        }
    }

    #[test]
    fn growth_nobody_has_seen_is_never_announced() {
        let mut app = sighting_app();
        step(&mut app, 5.0);
        assert!(!app.world().resource::<BlobProgress>().announced);
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
    }

    #[test]
    fn the_first_witness_reports_a_hint_not_a_walkthrough() {
        let mut app = sighting_app();
        app.world_mut().spawn((
            crate::crew::CrewMember {
                name: "Engineer Petrov".into(),
                role: "Engineering".into(),
            },
            Transform::from_xyz(2.0, crate::crew::BODY_OFFSET, 0.0),
        ));
        step(&mut app, 1.0);
        assert!(app.world().resource::<BlobProgress>().announced);
        let entries = &app.world().resource::<RadioLog>().entries;
        assert_eq!(entries.len(), 1, "one report, once");
        assert_eq!(entries[0].speaker.as_deref(), Some("Engineer Petrov"));
        assert!(entries[0].text.contains("south stair"));
        for spoiler in [
            "Space Cleaner",
            "ammonia",
            "strike",
            "splash",
            "core",
        ] {
            assert!(!entries[0].text.contains(spoiler), "{}", entries[0].text);
        }
    }

    // -- Infestation: a department the Blob holds cannot do its job -------

    fn infestation_app() -> App {
        let script = script();
        let mut campaign = Campaign::new(AntagId::Blob, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().lifecycle = crate::arc::ArcLifecycle::Module;
        let mut spots = CrisisSpots::default();
        for (index, site) in script.sites.iter().enumerate() {
            spots.insert(
                site.spot.clone(),
                Transform::from_xyz(index as f32 * 30.0, 1.0, 0.0),
            );
        }
        let progress = BlobProgress {
            campaign: Some(campaign.sole().id),
            run: Some(tunnel_run(&script)),
            ..default()
        };
        let mut app = App::new();
        app.insert_resource(threat::Authored(script))
            .insert_resource(campaign)
            .insert_resource(spots)
            .insert_resource(progress)
            .init_resource::<crate::utility_ai::DepartmentSupplies>()
            .init_resource::<Time>()
            .add_message::<crate::instability::StabilityEvent>()
            .add_systems(Update, apply_infestation);
        app
    }

    fn set_stage(app: &mut App, id: &str, stage: SiteStage) {
        let index = at(&app.world().resource::<Script>().0, id);
        app.world_mut()
            .resource_mut::<BlobProgress>()
            .run
            .as_mut()
            .unwrap()
            .sites[index]
            .stage = stage;
    }

    fn covered(app: &App, department: crate::orders::Department) -> f32 {
        app.world()
            .resource::<crate::utility_ai::DepartmentSupplies>()
            .infestation(department)
    }

    fn pace(app: &App, department: crate::orders::Department) -> f32 {
        app.world()
            .resource::<crate::utility_ai::DepartmentSupplies>()
            .pace_scale(department)
    }

    #[test]
    fn a_department_gets_worse_the_more_of_it_is_covered() {
        use crate::orders::Department;
        let mut app = infestation_app();
        step(&mut app, 1.0);
        assert_eq!(covered(&app, Department::Botany), 0.0);
        let clean = pace(&app, Department::Botany);

        set_stage(&mut app, "a_botany", SiteStage::Active);
        step(&mut app, 0.5);
        let foothold = covered(&app, Department::Botany);
        let slowed = pace(&app, Department::Botany);
        assert!(
            foothold > 0.0 && foothold < 1.0,
            "a foothold is not the whole room"
        );
        assert!(slowed > clean);

        set_stage(&mut app, "a_botany_1", SiteStage::Active);
        set_stage(&mut app, "a_botany_2", SiteStage::Active);
        step(&mut app, 0.5);
        assert_eq!(covered(&app, Department::Botany), 1.0);
        assert!(
            pace(&app, Department::Botany) > slowed,
            "worse as it spreads"
        );
        assert!(
            app.world()
                .resource::<crate::utility_ai::DepartmentSupplies>()
                .risk_scale(Department::Botany)
                > 1.0,
            "more accidents"
        );
        assert_eq!(covered(&app, Department::Medical), 0.0);

        // Clearing patches gives ground back a piece at a time.
        set_stage(&mut app, "a_botany_2", SiteStage::Spent);
        step(&mut app, 0.5);
        assert!(covered(&app, Department::Botany) < 1.0);

        // Once the arc is over, nothing stays covered.
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .outcome = Some(ArcOutcome::StoppedDirectly);
        step(&mut app, 0.5);
        assert_eq!(covered(&app, Department::Botany), 0.0);
    }

    #[test]
    fn stability_drains_in_proportion_to_coverage() {
        let mut app = infestation_app();
        set_stage(&mut app, "a_botany", SiteStage::Active);
        set_stage(&mut app, "a_botany_1", SiteStage::Active);
        set_stage(&mut app, "a_botany_2", SiteStage::Active);
        let drain = app.world().resource::<Script>().0.infestation_drain_seconds;
        let mut hits = 0;
        for _ in 0..((drain * 2.0 + 1.0) / 0.25) as usize {
            step(&mut app, 0.25);
            hits += app
                .world_mut()
                .resource_mut::<Messages<crate::instability::StabilityEvent>>()
                .drain()
                .filter(|event| {
                    matches!(event, crate::instability::StabilityEvent::DepartmentOverrun)
                })
                .count();
        }
        assert_eq!(
            hits, 2,
            "a fully covered department costs one hit per interval"
        );
    }

    #[test]
    fn crew_working_beside_live_growth_get_hurt() {
        let mut app = infestation_app();
        for id in ["a_botany", "a_botany_1", "a_botany_2"] {
            set_stage(&mut app, id, SiteStage::Active);
        }
        let beside = {
            let script = &app.world().resource::<Script>().0;
            let spot = &script.sites[at(script, "a_botany_1")].spot;
            app.world()
                .resource::<CrisisSpots>()
                .get(spot)
                .unwrap()
                .translation
        };
        let worker = app
            .world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: "Botanist Ivy".into(),
                    role: "Botany".into(),
                },
                Transform::from_translation(beside + Vec3::new(1.0, 0.0, 0.0)),
                Body::default(),
            ))
            .id();
        let far = app
            .world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: "Chef Oda".into(),
                    role: "Service".into(),
                },
                Transform::from_xyz(-500.0, 1.0, 0.0),
                Body::default(),
            ))
            .id();
        let injury = app
            .world()
            .resource::<Script>()
            .0
            .infestation_injury_seconds;
        step(&mut app, injury + 0.5);
        assert!(
            app.world()
                .get::<Body>(worker)
                .unwrap()
                .0
                .damage
                .toxin
                .is_positive(),
            "full coverage hurts whoever works beside it"
        );
        assert!(!app
            .world()
            .get::<Body>(far)
            .unwrap()
            .0
            .damage
            .toxin
            .is_positive());
    }

    /// Wall and ceiling markers sit metres above the floor. A worker on the
    /// floor under ceiling growth is still beside it.
    #[test]
    fn ceiling_growth_hurts_crew_on_the_floor_below() {
        let mut app = infestation_app();
        for id in ["a_botany", "a_botany_1", "a_botany_2"] {
            set_stage(&mut app, id, SiteStage::Active);
        }
        let overhead = {
            let script = &app.world().resource::<Script>().0;
            let spot = &script.sites[at(script, "a_botany_2")].spot;
            app.world()
                .resource::<CrisisSpots>()
                .get(spot)
                .unwrap()
                .translation
        };
        let worker = app
            .world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: "Grower Chen".into(),
                    role: "Botany".into(),
                },
                // Standing on the floor, 2.5 m under the ceiling marker.
                Transform::from_translation(overhead - Vec3::Y * 2.5),
                Body::default(),
            ))
            .id();
        // Several ticks: exposure is a roll against coverage share.
        let injury = app
            .world()
            .resource::<Script>()
            .0
            .infestation_injury_seconds;
        for _ in 0..8 {
            step(&mut app, injury + 0.5);
        }
        assert!(
            app.world()
                .get::<Body>(worker)
                .unwrap()
                .0
                .damage
                .toxin
                .is_positive(),
            "growth on the ceiling reaches whoever works underneath it"
        );
    }

    // -- Chemical counters ---------------------------------------------------

    fn db() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    fn dose(db: &ChemDb, parts: &[(&str, f64, f32)]) -> Solution {
        let mut solution = Solution::unbounded();
        for &(key, units, purity) in parts {
            let id = db.reagent(key);
            let _ = solution.add_profiled(
                id,
                chem_sim::Units::from_f64(units),
                purity,
                db.reagents.get(id).ph,
            );
        }
        solution
    }

    fn treat(
        run: &mut BlobRun,
        script: &BlobScript,
        db: &ChemDb,
        index: usize,
        parts: &[(&str, f64, f32)],
    ) -> TreatOutcome {
        let treatment = Treatment::of(&dose(db, parts), db, &script.damage);
        run.treat(script, index, &treatment, cleaning_threshold(script, db))
    }

    #[test]
    fn any_cleaner_as_strong_as_a_unit_of_space_cleaner_opens_tissue() {
        let (script, db) = (script(), db());
        let joint = at(&script, "a_feed");
        let opens = |parts: &[(&str, f64, f32)]| {
            let mut run = tunnel_run(&script);
            treat(&mut run, &script, &db, joint, parts).cleaned
        };
        assert!(
            opens(&[("space_cleaner", 1.0, 1.0)]),
            "the existing dose still works"
        );
        assert!(!opens(&[("space_cleaner", 0.9, 1.0)]));
        assert!(
            !opens(&[("space_cleaner", 1.0, 0.5)]),
            "impure cleaner is weaker"
        );
        assert!(opens(&[("space_cleaner", 2.0, 0.5)]));
        assert!(
            opens(&[("sterilizine", 0.5, 1.0)]),
            "a stronger cleaner needs less"
        );
        assert!(
            !opens(&[("drying_agent", 1.0, 1.0)]),
            "a weak one needs more"
        );
        assert!(opens(&[("drying_agent", 2.0, 1.0)]));
        assert!(!opens(&[]), "an empty splash does nothing");
        assert!(!opens(&[("water", 10.0, 1.0)]));
    }

    #[test]
    fn corrosion_opens_and_accumulates_until_the_joint_dies() {
        let (script, db) = (script(), db());
        let mut run = tunnel_run(&script);
        let feed = at(&script, "a_feed");
        run.sites[at(&script, "a_tunnel")].stage = SiteStage::Active;
        let acid = [("fluorosulfuric_acid", 10.0, 1.0)];
        let first = treat(&mut run, &script, &db, feed, &acid);
        assert!(first.corroded && !first.killed);
        assert!(matches!(
            run.sites[feed].stage,
            SiteStage::Suppressed { .. }
        ));
        assert!(
            (run.sites[feed].damage - 1.75).abs() < 1e-3,
            "35 strength-units is 1.75 points"
        );
        // Closing the sheath keeps the damage.
        for _ in 0..(script.suppression_seconds + script.bud_seconds) as usize + 2 {
            run.tick(&script, 1.0);
        }
        assert_eq!(run.sites[feed].stage, SiteStage::Active);
        assert!(treat(&mut run, &script, &db, feed, &acid).killed);
        assert_eq!(run.sites[feed].stage, SiteStage::Spent);
        assert!(
            matches!(
                run.sites[at(&script, "a_tunnel")].stage,
                SiteStage::Withering { .. }
            ),
            "downstream tissue withers the same way a severed branch does"
        );
        assert!(!run.resolved);
    }

    #[test]
    fn weak_corrosion_on_thin_growth_takes_more_than_one_splash() {
        let (script, db) = (script(), db());
        let mut run = tunnel_run(&script);
        let surface = at(&script, "a_medical_1");
        run.sites[surface].stage = SiteStage::Active;
        assert!(!treat(&mut run, &script, &db, surface, &[("lye", 10.0, 1.0)]).killed);
        assert!(treat(&mut run, &script, &db, surface, &[("lye", 10.0, 1.0)]).killed);
    }

    #[test]
    fn direct_ignition_scales_with_quantity_burns_and_is_put_out_by_cleaner() {
        let (script, db) = (script(), db());
        let half = Treatment::of(&dose(&db, &[("phlogiston", 2.5, 1.0)]), &db, &script.damage);
        let full = Treatment::of(
            &dose(&db, &[("phlogiston", 10.0, 1.0)]),
            &db,
            &script.damage,
        );
        assert!(half.pyrotechnic && full.pyrotechnic);
        let (half_intensity, _) = half.ignition.unwrap();
        let (full_intensity, seconds) = full.ignition.unwrap();
        assert!(
            (full_intensity - 2.0).abs() < 1e-4,
            "full authored intensity from 5u"
        );
        assert!((half_intensity - 1.0).abs() < 1e-4);
        assert!((seconds - 12.0).abs() < 1e-4);

        let mut run = tunnel_run(&script);
        let feed = at(&script, "a_feed");
        assert!(treat(&mut run, &script, &db, feed, &[("phlogiston", 10.0, 1.0)]).ignited);
        // 0.25 x intensity 2 = half a point a second.
        for _ in 0..10 {
            run.burn(&script, 0.1, &[]);
        }
        assert!((run.sites[feed].damage - 0.5).abs() < 1e-3);
        assert!(
            matches!(run.sites[feed].stage, SiteStage::Suppressed { .. }),
            "burning keeps it open"
        );
        let doused = treat(&mut run, &script, &db, feed, &[("space_cleaner", 5.0, 1.0)]);
        assert!(doused.doused);
        let scarred = run.sites[feed].damage;
        run.burn(&script, 1.0, &[]);
        assert_eq!(run.sites[feed].damage, scarred, "out, but the damage stays");
    }

    #[test]
    fn unlit_fuel_and_dry_thermite_are_only_preparation() {
        let (script, db) = (script(), db());
        for fuel in ["welding_fuel", "thermite", "oil"] {
            let treatment = Treatment::of(&dose(&db, &[(fuel, 10.0, 1.0)]), &db, &script.damage);
            assert!(treatment.pyrotechnic, "{fuel} still goes on into the world");
            assert_eq!(treatment.ignition, None, "{fuel} does no damage by itself");
            assert_eq!(treatment.corrosion, 0.0);
        }
    }

    #[test]
    fn a_burning_core_cannot_prepare_an_attack_and_takes_half() {
        let script = script();
        let mut run = tunnel_run(&script);
        let core = run.core;
        run.ignite(&script, core, 2.0, 30.0);
        run.burn(&script, 1.0, &[]);
        assert!(matches!(
            run.sites[core].stage,
            SiteStage::Suppressed { .. }
        ));
        assert!((run.sites[core].damage - 0.25).abs() < 1e-4, "half of 0.5");
        // Long enough fire takes the core all by itself.
        for _ in 0..30 {
            run.burn(&script, 1.0, &[]);
            run.ignite(&script, core, 2.0, 30.0);
        }
        assert!(run.resolved);
    }

    #[test]
    fn blasts_alone_can_destroy_the_core() {
        let script = script();
        let mut run = tunnel_run(&script);
        let core = run.core;
        let point_blank = chem_sim::body::explosion_damage(6.0, 0.0).total().as_f32();
        assert!(run.harm(&script, core, point_blank / script.damage.impact_per_point));
        assert!(run.resolved);
        assert!(run.sites.iter().all(|site| !site.stage.conducts()));
    }

    #[test]
    fn older_saves_keep_their_rupture_and_partial_damage_reloads() {
        let legacy: SiteState = ron::from_str("(stage:Suppressed(left:4.0),rupture:1)").unwrap();
        assert_eq!(legacy.rupture, 1);
        assert_eq!(legacy.damage, 0.0);
        assert_eq!(legacy.wounds(), 1.0);
        let untuned: String = include_str!("../../assets/data/station.blob.ron")
            .lines()
            .filter(|line| !line.trim_start().starts_with("damage:"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let legacy: BlobScript = ron::from_str(&untuned).unwrap();
        assert_eq!(legacy.damage.corrosion_per_point, 20.0);
        legacy.validate().unwrap();

        let script = script();
        let mut run = tunnel_run(&script);
        let feed = at(&script, "a_feed");
        run.suppress(&script, feed);
        run.strike(&script, feed);
        run.harm(&script, feed, 0.6);
        run.ignite(&script, feed, 1.5, 6.0);
        let reloaded: BlobRun = ron::from_str(&ron::to_string(&run).unwrap()).unwrap();
        assert!((reloaded.sites[feed].wounds() - 1.6).abs() < 1e-4);
        assert_eq!(reloaded.sites[feed].burn_left, 6.0);
        // One more punch-equivalent finishes it either way.
        let mut reloaded = reloaded;
        assert!(reloaded.harm(&script, feed, 0.4));
    }

    #[test]
    fn enlarged_tissue_is_reached_at_its_edge_without_more_reach() {
        let core = BlobSite {
            campaign: 1,
            index: 0,
            parent: None,
            role: SiteRole::Core,
            mount: SiteMount::Floor,
            stage: BlobVisualStage::Active,
            rupture: 0,
            warning: false,
            spread: 0,
            grown: GROWN,
            burn: 0,
            phase: 0,
            seared: 0,
        };
        let marker = Transform::from_xyz(0.0, 1.0, 0.0);
        let reach = crate::interaction::REACH;
        let near_edge = Vec3::new(3.45, 0.9, 0.0);
        assert!(
            !crate::interaction::authority_target_in_reach(near_edge, marker.translation, reach),
            "out of reach of the marker itself"
        );
        let point = tissue_point(&core, &marker, near_edge);
        assert!(crate::interaction::authority_target_in_reach(
            near_edge, point, reach
        ));
        let too_far = Vec3::new(4.8, 0.9, 0.0);
        assert!(!crate::interaction::authority_target_in_reach(
            too_far,
            tissue_point(&core, &marker, too_far),
            reach
        ));
        let joint = BlobSite {
            role: SiteRole::Joint,
            ..core
        };
        assert!(
            tissue_point(&joint, &marker, near_edge).distance(near_edge)
                > point.distance(near_edge),
            "smaller tissue is not reached as far"
        );
    }

    // -- The world reaching tissue ------------------------------------------

    fn exposure_app() -> App {
        let script = script();
        let mut campaign = Campaign::new(AntagId::Blob, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().lifecycle = crate::arc::ArcLifecycle::Module;
        let progress = BlobProgress {
            campaign: Some(campaign.sole().id),
            run: Some(tunnel_run(&script)),
            ..default()
        };
        let mut app = App::new();
        app.insert_resource(threat::Authored(script))
            .insert_resource(db())
            .insert_resource(campaign)
            .insert_resource(progress)
            .init_resource::<Time>()
            .add_message::<crate::hazards::ReactionImpact>()
            .add_message::<ToClients<BlobReaction>>()
            .add_systems(Update, expose_to_world);
        app
    }

    /// One live site of the tunnel tree, at `marker`.
    fn place(app: &mut App, id: &str, marker: Vec3) -> usize {
        let script = app.world().resource::<Script>().0.clone();
        let index = at(&script, id);
        let campaign = app.world().resource::<Campaign>().sole().id.0;
        let def = &script.sites[index];
        app.world_mut().spawn((
            BlobSite {
                campaign,
                index: index as u8,
                parent: None,
                role: def.role,
                mount: def.mount,
                stage: BlobVisualStage::Active,
                rupture: 0,
                warning: false,
                spread: 0,
                grown: GROWN,
                burn: 0,
                phase: 0,
                seared: 0,
            },
            def.placed(marker),
        ));
        app.world_mut()
            .resource_mut::<BlobProgress>()
            .run
            .as_mut()
            .unwrap()
            .sites[index]
            .stage = SiteStage::Active;
        index
    }

    fn spill(app: &mut App, parts: &[(&str, f64, f32)], at: Vec3, ignited: f32) -> Entity {
        let solution = dose(app.world().resource::<ChemDb>(), parts);
        let mut puddle = ChemicalPuddle::from_solution(solution, None);
        puddle.ignited = ignited > 0.0;
        puddle.ignition_intensity = ignited;
        app.world_mut()
            .spawn((puddle, Transform::from_translation(at)))
            .id()
    }

    fn tick(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    fn damage(app: &App, index: usize) -> f32 {
        app.world()
            .resource::<BlobProgress>()
            .run
            .as_ref()
            .unwrap()
            .sites[index]
            .damage
    }

    #[test]
    fn a_fire_beside_floor_tissue_burns_it_and_overlapping_flames_do_not_stack() {
        let mut app = exposure_app();
        // A floor joint: its marker a metre over a floor at y = 0.
        let joint = place(&mut app, "a_tunnel", Vec3::new(0.0, 1.0, 0.0));
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(0.6, 0.02, 0.0),
            2.0,
        );
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(-0.6, 0.02, 0.0),
            2.0,
        );
        tick(&mut app, 0.0);
        tick(&mut app, 0.2);
        // One fire's worth: 0.25 x 2 x 0.2 s.
        assert!(
            (damage(&app, joint) - 0.1).abs() < 1e-3,
            "{}",
            damage(&app, joint)
        );
    }

    #[test]
    fn every_spray_tool_can_open_blob_tissue_with_real_cleaner() {
        for kind in [
            ContainerKind::SprayBottle,
            ContainerKind::PressureSprayer,
            ContainerKind::WaterGun,
            ContainerKind::ChemicalJet,
        ] {
            let mut app = exposure_app();
            app.init_resource::<RadioLog>()
                .add_message::<FromClient<ApplyHeldRequested>>()
                .add_systems(Update, apply_chemistry.before(expose_to_world));
            let index = place(&mut app, "a_tunnel", Vec3::new(0.0, 1.0, 0.0));
            let target = app
                .world_mut()
                .query::<(Entity, &BlobSite)>()
                .iter(app.world())
                .find(|(_, site)| site.index as usize == index)
                .unwrap()
                .0;
            let player = app
                .world_mut()
                .spawn((
                    Chemist {
                        client: ClientId::Server,
                    },
                    Body::default(),
                    Transform::from_xyz(1.2, 1.0, 0.0),
                ))
                .id();
            let mut container = Container::new(kind);
            let cleaner = app.world().resource::<ChemDb>().reagent("space_cleaner");
            let _ = container.solution.add(cleaner, chem_sim::Units::whole(15));
            let item = app
                .world_mut()
                .spawn((
                    container,
                    InventorySlot {
                        owner: player,
                        slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
                    },
                ))
                .id();
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ApplyHeldRequested {
                    aim: None,
                    spray_payload: Some(item),
                    hand: crate::containers::Hand::Right,
                    target: Some(target),
                    point: None,
                },
            });
            app.update();
            assert_eq!(
                app.world()
                    .resource::<BlobProgress>()
                    .run
                    .as_ref()
                    .unwrap()
                    .effective_doses,
                1,
                "{kind:?}"
            );
            assert_eq!(
                app.world()
                    .get::<Container>(item)
                    .unwrap()
                    .solution
                    .total_volume(),
                chem_sim::Units::whole(15) - kind.application_dose(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn unlit_fuel_and_fires_on_another_deck_or_behind_a_wall_do_nothing() {
        let mut app = exposure_app();
        let joint = place(&mut app, "a_tunnel", Vec3::new(0.0, 1.0, 0.0));
        let wall = place(&mut app, "a_feed", Vec3::new(0.0, 1.75, 1.0));
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(0.5, 0.02, 0.0),
            0.0,
        );
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(0.5, -3.58, 0.0),
            2.0,
        );
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(0.0, 0.02, 1.2),
            2.0,
        );
        // Close enough to burn it, but on the far side of a wall.
        spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(5.2, 0.02, 0.0),
            2.0,
        );
        app.world_mut().spawn((
            Transform::from_xyz(4.9, 1.5, 0.0),
            Solid {
                half_extents: Vec3::new(0.05, 1.5, 3.0),
            },
        ));
        place(&mut app, "a_rim", Vec3::new(4.6, 1.0, 0.0));
        let rim = at(&app.world().resource::<Script>().0, "a_rim");
        for _ in 0..5 {
            tick(&mut app, 0.2);
        }
        assert_eq!(damage(&app, joint), 0.0, "unlit fuel is preparation");
        assert_eq!(
            damage(&app, wall),
            0.0,
            "a floor fire never reaches wall tissue"
        );
        assert_eq!(damage(&app, rim), 0.0, "nor through a wall");
    }

    #[test]
    fn a_film_reaches_growth_on_its_own_face_and_burns_growth_on_the_ceiling() {
        for (normal, reached) in [(Vec3::X, true), (Vec3::NEG_X, false)] {
            let mut app = exposure_app();
            // `a_feed` grows on a wall facing +X.
            let feed = place(&mut app, "a_feed", Vec3::new(0.0, 1.75, 1.0));
            let acid = spill(
                &mut app,
                &[("fluorosulfuric_acid", 10.0, 1.0)],
                Vec3::new(-0.2, 1.75, 1.3),
                0.0,
            );
            app.world_mut()
                .get_mut::<ChemicalPuddle>(acid)
                .unwrap()
                .normal = Some(normal);
            tick(&mut app, 0.1);
            assert_eq!(damage(&app, feed) > 0.0, reached, "film facing {normal}");
        }

        let mut app = exposure_app();
        let marker = Vec3::new(-1.0, 2.9, 0.0);
        let gate = place(&mut app, "a_gate", marker);
        let underside = marker.y + 0.25 - crate::lab::CEILING_PANEL_DROP;
        let fire = spill(
            &mut app,
            &[("welding_fuel", 10.0, 1.0)],
            Vec3::new(-0.8, underside, 0.0),
            2.0,
        );
        app.world_mut()
            .get_mut::<ChemicalPuddle>(fire)
            .unwrap()
            .normal = Some(Vec3::NEG_Y);
        tick(&mut app, 0.0);
        tick(&mut app, 0.2);
        assert!(damage(&app, gate) > 0.0, "a burning ceiling film burns it");
    }

    #[test]
    fn a_corrosive_spill_counts_once_and_an_extinguisher_puts_tissue_out() {
        let mut app = exposure_app();
        let joint = place(&mut app, "a_tunnel", Vec3::new(0.0, 1.0, 0.0));
        spill(
            &mut app,
            &[("fluorosulfuric_acid", 10.0, 1.0)],
            Vec3::new(0.5, 0.02, 0.0),
            0.0,
        );
        let direct = spill(
            &mut app,
            &[("fluorosulfuric_acid", 10.0, 1.0)],
            Vec3::new(-0.5, 0.02, 0.0),
            0.0,
        );
        app.world_mut().entity_mut(direct).insert(DirectRelease);
        tick(&mut app, 0.1);
        tick(&mut app, 0.1);
        assert!(
            (damage(&app, joint) - 1.75).abs() < 1e-3,
            "{}",
            damage(&app, joint)
        );
        {
            let mut progress = app.world_mut().resource_mut::<BlobProgress>();
            let run = progress.run.as_mut().unwrap();
            run.sites[joint].burn_intensity = 1.0;
            run.sites[joint].burn_left = 20.0;
        }
        spill(
            &mut app,
            &[("carbon_dioxide", 10.0, 1.0)],
            Vec3::new(1.5, 0.02, 0.0),
            0.0,
        );
        tick(&mut app, 0.1);
        let run = app.world().resource::<BlobProgress>().run.clone().unwrap();
        assert_eq!(run.sites[joint].burn_left, 0.0);
        assert!(run.sites[joint].damage >= 1.75);
    }

    #[test]
    fn blasts_fall_off_with_distance_and_reach_ceiling_tissue() {
        let mut app = exposure_app();
        let joint = place(&mut app, "a_tunnel", Vec3::new(0.0, 1.0, 0.0));
        let far = place(&mut app, "a_rim", Vec3::new(4.0, 1.0, 0.0));
        let ceiling = place(&mut app, "a_gate", Vec3::new(-1.0, 2.9, 0.0));
        app.world_mut()
            .resource_mut::<Messages<crate::hazards::ReactionImpact>>()
            .write(crate::hazards::ReactionImpact {
                origin: Vec3::new(0.0, 0.5, 0.0),
                // Weak enough to leave the joint, and so the tree, alive.
                blast: 1.8,
                burn: 0.0,
            });
        tick(&mut app, 0.01);
        let near = damage(&app, joint);
        assert!(near > 0.5, "{near}");
        assert!(damage(&app, far) < near * 0.5);
        assert!(damage(&app, ceiling) > 0.0, "blasts are not floor-bound");
    }

    #[test]
    fn punches_ruptures_and_core_pulses_each_sound_off_where_they_happen() {
        let mut app = App::new();
        app.add_message::<ToClients<BlobReaction>>()
            .add_message::<EmitWorldSfx>()
            .add_systems(Update, play_reaction_sounds);
        let core = app
            .world_mut()
            .spawn((
                BlobSite {
                    campaign: 1,
                    index: 0,
                    parent: None,
                    role: SiteRole::Core,
                    mount: SiteMount::Floor,
                    stage: BlobVisualStage::Active,
                    rupture: 0,
                    warning: false,
                    spread: 0,
                    grown: GROWN,
                    burn: 0,
                    phase: 0,
                    seared: 0,
                },
                Transform::from_xyz(5.0, 1.0, 0.0),
            ))
            .id();
        for kind in [
            BlobReactionKind::ProtectedPunch,
            BlobReactionKind::ExposedPunch,
            BlobReactionKind::Ruptured,
            BlobReactionKind::CorePulse,
            BlobReactionKind::Corroded,
        ] {
            app.world_mut()
                .resource_mut::<Messages<ToClients<BlobReaction>>>()
                .write(ToClients {
                    targets: SendTargets::All,
                    message: BlobReaction {
                        target: core,
                        kind,
                        direction: Vec3::X,
                        strength: 1.0,
                    },
                });
        }
        app.update();
        let heard: Vec<Sfx> = app
            .world()
            .resource::<Messages<EmitWorldSfx>>()
            .iter_current_update_messages()
            .map(|sound| sound.sound)
            .collect();
        assert_eq!(
            heard,
            [
                Sfx::BlobStruck,
                Sfx::BlobStruck,
                Sfx::BlobBurst,
                Sfx::BlobAttack
            ],
            "corrosion already has its own cue"
        );
    }
}
