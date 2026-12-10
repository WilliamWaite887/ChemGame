//! What the chemist knows how to make, and how they come to know it.
//!
//! `chem_sim` deliberately knows nothing about any of this. The resolver
//! always simulates real chemistry; whether the player has written the recipe
//! down is a separate question, and conflating the two would mean a beaker
//! behaving differently depending on who is holding it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Category, ChemData, ReactionId, ReagentId};
use serde::{Deserialize, Serialize};

use crate::chem_data::ChemDb;
use crate::machines::ReactionsFired;
use crate::net::is_authority;
use crate::radio::{RadioEntry, RadioLog};
use crate::AppState;

/// The recipes a chemist starts the shift knowing.
///
/// One per treatment category, so the opening order pool is not a single
/// medicine on repeat, and between them every way of making something:
/// ambient mixing (the first three), agitation (mannitol, potassium iodide),
/// a catalyst (helbital, over copper), and the reaction chamber plus pH
/// control (calomel — its own pH 1.5 product stalls it below 5 unless the
/// batch is buffered). Calomel is the exception that doubles up Antitoxins,
/// because dylovene is the tutorial's and hyronalin's root.
pub const STARTING_RECIPES: [&str; 7] = [
    "inaprovaline",
    "dylovene",
    "kelotane",
    "mannitol",
    "potassium_iodide",
    "helbital",
    "calomel",
];

/// Hints visible before any research is spent.
const FREE_HINTS: usize = 1;
/// Research points a hint costs. Every recipe's last hint is the literal
/// recipe, so this is what paces "deduction over a small candidate set" into
/// actually being deduction rather than a two-delivery unlock: a typical
/// 3-hint recipe now costs 6 points (≈6 deliveries, or three purchased
/// grants) to fully reveal instead of 2. `FREE_HINTS` stays untouched — the
/// one free hint is what bootstraps the very first reasoned guess. Raised
/// from 2 (M11) alongside the reagent unlock-cost tripling, so hints and
/// reagent unlocks compete meaningfully for the same research points instead
/// of hints being nearly free by comparison.
pub const HINT_COST: u32 = 3;
/// Points earned for a clean delivery of the weakest chemical that could
/// satisfy the order. See [`research_for_delivery`] for what a better one
/// pays.
pub const RESEARCH_PER_SUCCESS: u32 = 1;

/// Research a clean delivery of a reagent with this `potency` is worth.
///
/// Scaled by the same authored `potency` that already decides department
/// favor, on the same `saturating_sub(1)` convention `orders::reputation_delta`
/// uses: the weakest member of a category pays exactly what every delivery
/// used to, and a stronger answer pays more (arithrazine 3 → 3 points, against
/// hyronalin's 1). Research and standing agreeing on what "better" means is
/// the point — a chemist who reaches past the bare minimum should not have to
/// pick which currency it earns them. Anything with no potency at all — an
/// illicit reagent, a precursor — still pays the flat
/// [`RESEARCH_PER_SUCCESS`].
pub fn research_for_delivery(potency: u32) -> u32 {
    RESEARCH_PER_SUCCESS + potency.saturating_sub(1)
}

/// Research value after accounting for the quality of the delivered portion.
///
/// Accepted low-purity medicine remains useful, but cannot pay the same as a
/// clean batch. One point is retained for any successful delivery so early
/// low-potency orders never become a progression dead end.
pub fn research_for_delivery_at_purity(potency: u32, purity: f32) -> u32 {
    let clean_value = research_for_delivery(potency);
    ((clean_value as f32 * purity.clamp(0.0, 1.0)).ceil() as u32).max(1)
}

/// Research to buy each successive ChemMaster 5000 tier. Index `n` is the cost
/// of moving from tier `n` to tier `n + 1`, so this is one shorter than
/// [`DISPENSE_PURITY`].
///
/// Cheap early and steep late, deliberately: the first upgrade should land
/// while the player still remembers being annoyed at dirty reagents, and the
/// last should be a real endgame purchase. These compete with hints
/// ([`HINT_COST`]) for the same bank rather than being a parallel currency.
///
/// The tier is no longer a *stock* lock — every dispensable reagent is
/// available from minute one. It buys quality, not access.
pub const DISPENSER_TIER_COSTS: [u32; 5] = [8, 16, 30, 50, 80];

/// Purity of a reagent the ChemMaster 5000 hands out, per tier.
///
/// This is the raw dispensed reagent only. Reactions never read it directly:
/// `chem_sim::Reaction::product_purity` inherits `input_purity` and can only
/// lower it at non-optimal pH. Multiple synthesis steps do not multiply the
/// dispenser quality again; purification and operating conditions determine it.
///
/// Tier 0 sits clear of the dense 0.25–0.40 band of authored `min_purity`
/// gates on purpose. A reaction below its gate refuses to start at all rather
/// than producing worse output, so a lower floor here would close most of the
/// recipe tree on a fresh save and read as a bug rather than a difficulty.
/// Single-step chemistry always works at tier 0; depth is what wants the HPLC.
pub const DISPENSE_PURITY: [f32; 6] = [0.80, 0.85, 0.90, 0.94, 0.97, 1.00];

/// Distinct reagents a beaker can hold when it reacts and still count as a
/// focused experiment worth learning from — see
/// `chem_sim::ResolveReport::distinct_reagents` for why this works at all: a
/// legitimate build, however deep the chain, never has more present at once
/// than its widest single step's own reactant-plus-catalyst count (4, for
/// `smoke_powder`), because the resolver eagerly consumes intermediates as
/// they form. `5` gives that one unit of slack for a leftover catalyst from
/// an earlier step still sitting in the beaker, while comfortably refusing a
/// dump of most/all base reagents at once. Pinned by
/// `every_reactions_reactant_and_catalyst_count_fits_under_the_crowd_threshold`.
pub const CROWD_THRESHOLD: usize = 5;

use crate::saves::SaveSlot;

pub(crate) mod mastery;

pub struct KnowledgePlugin;

impl Plugin for KnowledgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<RecipeDiscovered>()
            .add_server_message::<KnowledgeSync>(Channel::Ordered)
            // A deliberately explicit playtest escape hatch. It still goes
            // through the authority so a guest cannot unlock only their local
            // notebook and be overwritten by the next sync.
            .add_client_message::<UnlockAllRequested>(Channel::Ordered)
            // Same reasoning as the line above: career-wide, carries no
            // `Entity`, so nothing for `MapEntities` to translate.
            .add_client_message::<BuyHintRequested>(Channel::Ordered)
            .add_mapped_client_message::<UpgradeDispenserRequested>(Channel::Ordered)
            .add_systems(OnEnter(AppState::Playing), initialise_knowledge)
            .add_systems(
                Update,
                (
                    // The shared notebook belongs to the lab, so the server
                    // owns it and only the server writes the save file.
                    (
                        handle_unlock_all,
                        handle_hint_purchase,
                        handle_dispenser_upgrade,
                        learn_from_experiments,
                        mastery::record_manufacture,
                        mastery::clear_empty_batches,
                        broadcast_knowledge,
                    )
                        .chain()
                        .after(crate::machines::tick_reactions)
                        .run_if(is_authority),
                    apply_knowledge.run_if(in_state(ClientState::Connected)),
                )
                    .run_if(in_state(AppState::Playing)),
            )
            .add_systems(
                PostUpdate,
                persist_knowledge
                    .run_if(is_authority)
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// A playtester asking to bypass progression and expose the complete chemistry
/// sandbox. Base stock is already open, so this reveals every recipe.
#[derive(Message, Serialize, Deserialize)]
pub struct UnlockAllRequested;

/// Debug-only, deliberately: the message itself carries no per-client check
/// (there is nothing to check — it is a career-wide playtest shortcut, not a
/// purchase), so the guard has to sit here rather than on the button that
/// sends it. Without this a release build's host still ran the handler for
/// *any* connected guest who sent the message, button or no button — free,
/// permanent, career-wide unlock of every recipe for the price of one click.
#[cfg(debug_assertions)]
fn handle_unlock_all(
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<UnlockAllRequested>>,
    mut knowledge: ResMut<Knowledge>,
) {
    for _ in requests.read() {
        knowledge.unlock_all(&db);
    }
}

/// Release build's half of the guard above: drains the message queue so a
/// guest's request does not pile up unread, but never touches `Knowledge`.
#[cfg(not(debug_assertions))]
fn handle_unlock_all(mut requests: MessageReader<FromClient<UnlockAllRequested>>) {
    for _ in requests.read() {
        warn!("ignoring UnlockAllRequested: playtest-only, disabled in this build");
    }
}

/// A client asking to spend [`HINT_COST`] on the next hint for one recipe.
///
/// Career-wide because the notebook belongs to the lab, not to whoever happens
/// to be clicking. This
/// button used to mutate the local `Knowledge` directly, which worked on the
/// host and did nothing at all for a guest — their purchase was silently
/// overwritten by the very next [`KnowledgeSync`], costing them the hint and
/// visibly refunding points that had never actually been spent. Routing it
/// through the authority the way every other career-wide purchase already does
/// is the whole fix.
#[derive(Message, Serialize, Deserialize)]
pub struct BuyHintRequested {
    pub reaction: ReactionId,
}

fn handle_hint_purchase(
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<BuyHintRequested>>,
    mut knowledge: ResMut<Knowledge>,
) {
    for request in requests.read() {
        // `buy_hint` re-checks affordability and availability itself, so an
        // out-of-date or hand-crafted request buys nothing rather than going
        // into debt — the same trust boundary every other client message here
        // sits behind.
        knowledge.buy_hint(&db, request.reaction);
    }
}

/// Buy the next purity tier from the ChemMaster panel.
#[derive(Message, Clone, Serialize, Deserialize, MapEntities)]
pub struct UpgradeDispenserRequested {
    #[entities]
    pub machine: Entity,
    pub turn: u64,
}

fn handle_dispenser_upgrade(
    mut requests: MessageReader<FromClient<UpgradeDispenserRequested>>,
    mut knowledge: ResMut<Knowledge>,
    machines: Query<&crate::machines::Machine>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    bodies: Query<&crate::body::Body>,
    blood: Query<&crate::body::Bloodstream>,
) {
    for request in requests.read() {
        if crate::machines::authorized_machine_actor(
            request.client_id,
            request.turn,
            machines.get(request.machine).ok(),
            &[crate::machines::MachineKind::ChemMaster5000],
            &chemists,
            &bodies,
            &blood,
        )
        .is_some()
        {
            knowledge.buy_upgrade();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Entry {
    Known,
    Locked { hints_revealed: usize },
}

/// Announced when a recipe is worked out, however it happened.
#[derive(Message)]
pub struct RecipeDiscovered {
    pub name: String,
}

#[derive(Resource, Default)]
pub struct Knowledge {
    pub mastery: mastery::Mastery,
    residue_reactions: HashSet<ReactionId>,
    entries: HashMap<ReactionId, Entry>,
    pub research_points: u32,
    /// Historical save field from the retired dispenser upgrade track.
    /// Retained so old careers deserialize without migration data loss.
    dispenser_tier: u32,
}

impl Knowledge {
    /// Starts a chemist off knowing [`STARTING_RECIPES`] and nothing else.
    pub fn new(data: &ChemData) -> Self {
        let mut entries = HashMap::new();
        for reaction in data.reactions.iter() {
            let known = reaction.residue || STARTING_RECIPES.contains(&reaction.key.as_str());
            entries.insert(
                reaction.id,
                if known {
                    Entry::Known
                } else {
                    Entry::Locked {
                        hints_revealed: FREE_HINTS,
                    }
                },
            );
        }
        Knowledge {
            mastery: mastery::Mastery::default(),
            residue_reactions: data
                .reactions
                .iter()
                .filter(|r| r.residue)
                .map(|r| r.id)
                .collect(),
            entries,
            research_points: 0,
            dispenser_tier: 0,
        }
    }

    pub fn entry(&self, reaction: ReactionId) -> Entry {
        self.entries
            .get(&reaction)
            .copied()
            .unwrap_or(Entry::Locked { hints_revealed: 0 })
    }

    pub fn is_known(&self, reaction: ReactionId) -> bool {
        self.entry(reaction) == Entry::Known
    }

    pub fn known_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|(id, entry)| **entry == Entry::Known && !self.residue_reactions.contains(id))
            .count()
    }

    /// Marks a recipe as learned. Returns true if this was news.
    ///
    /// The bare form, used when loading a save. Anything that represents a
    /// chemist actually working a recipe out should call [`Self::discover`]
    /// instead, or the discovery pays nothing.
    pub fn learn(&mut self, reaction: ReactionId) -> bool {
        let already = self.is_known(reaction);
        self.entries.insert(reaction, Entry::Known);
        !already
    }

    /// Research handed back for working a recipe out instead of buying it.
    ///
    /// Exactly what was left unspent on that recipe: every hint still
    /// unrevealed, at what it would have cost to reveal. Deducing a recipe at
    /// the bench — or reverse-engineering a sample in the analyzer — is
    /// therefore worth precisely what not having to buy the rest of its hints
    /// saved, and a chemist who bought their way most of the way there gets
    /// correspondingly little back. Discovery used to be worth nothing in
    /// research terms at all, which left the first dispenser tier 24 clean
    /// deliveries away with no way to shorten it by being good at the job.
    pub fn discovery_payback(&self, data: &ChemData, reaction: ReactionId) -> u32 {
        match self.entry(reaction) {
            Entry::Known => 0,
            Entry::Locked { hints_revealed } => {
                let hints = data.reactions.get(reaction).hints.len();
                hints.saturating_sub(hints_revealed) as u32 * HINT_COST
            }
        }
    }

    /// Learns a recipe the chemist worked out, and pays the discovery back.
    ///
    /// Returns the points awarded, or `None` if the recipe was already known —
    /// the caller needs both facts, and a bare `bool` plus a second lookup
    /// would let the two disagree about which recipe was news.
    pub fn discover(&mut self, data: &ChemData, reaction: ReactionId) -> Option<u32> {
        let payback = self.discovery_payback(data, reaction);
        if !self.learn(reaction) {
            return None;
        }
        self.award_research(payback);
        Some(payback)
    }

    pub fn award_research(&mut self, points: u32) {
        self.research_points += points;
    }

    /// Whether another hint exists to buy for this recipe.
    pub fn hint_available(&self, data: &ChemData, reaction: ReactionId) -> bool {
        match self.entry(reaction) {
            Entry::Known => false,
            Entry::Locked { hints_revealed } => {
                hints_revealed < data.reactions.get(reaction).hints.len()
            }
        }
    }

    /// Spends a point to reveal one more hint. Returns false if the chemist
    /// cannot afford it or there is nothing left to reveal.
    pub fn buy_hint(&mut self, data: &ChemData, reaction: ReactionId) -> bool {
        if self.research_points < HINT_COST || !self.hint_available(data, reaction) {
            return false;
        }
        if let Some(Entry::Locked { hints_revealed }) = self.entries.get_mut(&reaction) {
            *hints_revealed += 1;
            self.research_points -= HINT_COST;
            return true;
        }
        false
    }

    /// Reveals one more hint for free: a JOYEUSE advisory. Returns false
    /// if there is nothing left to reveal.
    pub fn grant_hint(&mut self, data: &ChemData, reaction: ReactionId) -> bool {
        if !self.hint_available(data, reaction) {
            return false;
        }
        let hints_revealed = match self.entry(reaction) {
            Entry::Locked { hints_revealed } => hints_revealed + 1,
            Entry::Known => return false,
        };
        self.entries
            .insert(reaction, Entry::Locked { hints_revealed });
        true
    }

    /// Everything the ChemMaster can dispense directly at this lab.
    #[cfg(test)]
    pub fn dispensable(&self, data: &ChemData) -> HashSet<ReagentId> {
        data.reagents
            .iter()
            .filter(|r| self.is_reagent_unlocked(data, r.id))
            .map(|r| r.id)
            .collect()
    }

    /// Direct dispensing serves base stock and the lab's mastered recipes.
    pub fn is_reagent_unlocked(&self, data: &ChemData, reagent: ReagentId) -> bool {
        reagent.index() < data.reagents.len()
            && (data.reagents.get(reagent).dispensable || self.is_mastered_product(data, reagent))
    }

    pub(crate) fn is_mastered_product(&self, data: &ChemData, reagent: ReagentId) -> bool {
        mastery::recipe_for(data, reagent)
            .is_some_and(|recipe| self.is_known(recipe.id) && self.mastery.is_mastered(&recipe.key))
    }

    /// Research points to upgrade the ChemMaster 5000 to its next tier, or `None`
    /// if it is already at the highest tier.
    pub fn next_upgrade_cost(&self) -> Option<u32> {
        DISPENSER_TIER_COSTS
            .get(self.dispenser_tier as usize)
            .copied()
    }

    /// The current ChemMaster 5000 tier.
    pub fn dispenser_tier(&self) -> u32 {
        self.dispenser_tier
    }

    /// Highest tier that can be reached.
    pub fn max_dispenser_tier() -> u32 {
        DISPENSER_TIER_COSTS.len() as u32
    }

    /// Purity of whatever the ChemMaster 5000 dispenses at the current tier.
    ///
    /// Saturates at the top of [`DISPENSE_PURITY`] so a save written by a
    /// future build with more tiers still dispenses something sensible rather
    /// than panicking on an out-of-range index.
    pub fn dispense_purity(&self) -> f32 {
        DISPENSE_PURITY
            .get(self.dispenser_tier as usize)
            .copied()
            .unwrap_or(1.0)
    }

    /// Spends research on the next ChemMaster 5000 tier.
    ///
    /// Re-checks affordability itself, exactly as [`Knowledge::buy_hint`] does:
    /// this is the trust boundary for the request, not the panel that offered
    /// it, so a stale or hand-crafted message buys nothing rather than putting
    /// the bank into debt.
    pub fn buy_upgrade(&mut self) -> bool {
        let Some(cost) = self.next_upgrade_cost() else {
            return false;
        };
        if self.research_points < cost {
            return false;
        }
        self.research_points -= cost;
        self.dispenser_tier += 1;
        true
    }

    /// A free recalibration, for a discovery milestone. `false` at the top tier.
    pub fn grant_upgrade(&mut self) -> bool {
        if self.next_upgrade_cost().is_none() {
            return false;
        }
        self.dispenser_tier += 1;
        true
    }

    /// Exposes every ChemMaster 5000 reagent and recipe without spending research.
    /// Intended for the labelled playtest control, not normal progression.
    pub fn unlock_all(&mut self, data: &ChemData) {
        self.dispenser_tier = DISPENSER_TIER_COSTS.len() as u32;
        for reaction in data.reactions.iter() {
            self.learn(reaction.id);
        }
    }

    /// Every reagent the chemist can currently produce, plus the base reagents
    /// they can dispense.
    pub fn available_reagents(&self, data: &ChemData) -> HashSet<ReagentId> {
        self.available_reagents_at_tier(data, self.dispenser_tier)
    }

    /// What can be made from ChemMaster 5000 stock plus chemistry physically in the
    /// lab right now.
    ///
    /// The book intentionally treats produce as a discoverable root, but a
    /// timed order must not pretend a randomly delivered Koibean or
    /// Glowshroom is already on the counter. Order generation uses this
    /// inventory-aware view; recipe guidance continues to use
    /// [`Self::available_reagents`].
    pub fn available_reagents_with_inventory(
        &self,
        data: &ChemData,
        inventory: impl IntoIterator<Item = ReagentId>,
    ) -> HashSet<ReagentId> {
        let mut available: HashSet<ReagentId> = data
            .reagents
            .dispensable()
            .map(|reagent| reagent.id)
            .collect();
        available.extend(inventory);
        self.close_known_reactions(data, available)
    }

    /// What this notebook can produce from base and external roots. `tier` is
    /// the retired save field and deliberately has no effect.
    fn available_reagents_at_tier(&self, data: &ChemData, tier: u32) -> HashSet<ReagentId> {
        let _ = tier;
        // External grinder inputs are roots of the same dependency graph as
        // ChemMaster 5000 stock. Omitting them here made produce-backed recipes
        // physically craftable but invisible to frontier badges and order
        // reachability — exactly the progression systems that are supposed
        // to teach the player where those ingredients come from.
        let available: HashSet<ReagentId> = data.reagents.raw().map(|reagent| reagent.id).collect();

        self.close_known_reactions(data, available)
    }

    fn close_known_reactions(
        &self,
        data: &ChemData,
        mut available: HashSet<ReagentId>,
    ) -> HashSet<ReagentId> {
        // Known recipes feed each other, so keep going until nothing new
        // appears rather than making a single pass.
        loop {
            let mut grew = false;
            for product in data.material_products_from(&available) {
                grew |= available.insert(product);
            }
            for reaction in data.reactions.iter() {
                if !self.is_known(reaction.id) {
                    continue;
                }
                let inputs_ready = reaction
                    .reactants
                    .iter()
                    .chain(reaction.catalysts.iter())
                    .all(|(id, _)| available.contains(id));
                if inputs_ready {
                    for product in reaction.product_ids() {
                        grew |= available.insert(product);
                    }
                }
            }
            if !grew {
                break;
            }
        }
        available
    }

    /// Products suitable for a forgiving development request: unavailable
    /// now, but reachable through at most one currently-unknown reaction.
    /// Deep chains stay hidden until their own
    /// prerequisites become real rather than piling several locks into one
    /// supposedly motivating order.
    pub fn development_reagents(&self, data: &ChemData) -> HashSet<ReagentId> {
        let current = self.available_reagents(data);
        let preview_tier = self
            .next_upgrade_cost()
            .map(|_| self.dispenser_tier.saturating_add(1))
            .unwrap_or(self.dispenser_tier);
        let with_next_tier = self.available_reagents_at_tier(data, preview_tier);
        let mut development = with_next_tier.clone();

        for reaction in data
            .reactions
            .iter()
            .filter(|reaction| !self.is_known(reaction.id))
        {
            let inputs_ready = reaction
                .reactants
                .iter()
                .chain(reaction.catalysts.iter())
                .all(|(id, _)| with_next_tier.contains(id));
            if inputs_ready {
                development.extend(reaction.product_ids());
            }
        }

        development.retain(|reagent| !current.contains(reagent));
        development
    }

    /// One-recipe development frontier constrained by current physical stock.
    pub fn development_reagents_with_inventory(
        &self,
        data: &ChemData,
        inventory: impl IntoIterator<Item = ReagentId>,
    ) -> HashSet<ReagentId> {
        let current = self.available_reagents_with_inventory(data, inventory);
        let mut development = current.clone();
        for reaction in data
            .reactions
            .iter()
            .filter(|reaction| !self.is_known(reaction.id))
        {
            if reaction
                .reactants
                .iter()
                .chain(&reaction.catalysts)
                .all(|(reagent, _)| current.contains(reagent))
            {
                development.extend(reaction.product_ids());
            }
        }
        development.retain(|reagent| !current.contains(reagent));
        development
    }

    /// Whether something that does `remedy`'s job is makeable now or one
    /// unknown recipe away (the development frontier). A station event that
    /// would ask Chemistry for a remedy waits until this holds, so nobody asks
    /// for an answer the player has no way yet to discover.
    pub fn within_reach(&self, data: &ChemData, remedy: crate::orders::Remedy) -> bool {
        let development = self.development_reagents(data);
        self.available_reagents(data)
            .iter()
            .chain(&development)
            .any(|&reagent| remedy.accepts(data.reagents.get(reagent)))
    }

    /// Locked recipes whose ingredients the chemist can already obtain.
    ///
    /// This is the set worth asking for: reachable with one experiment, but
    /// not yet written down.
    pub fn frontier(&self, data: &ChemData) -> Vec<ReactionId> {
        let available = self.available_reagents(data);
        data.reactions
            .iter()
            .filter(|reaction| !self.is_known(reaction.id))
            .filter(|reaction| {
                reaction
                    .reactants
                    .iter()
                    .chain(reaction.catalysts.iter())
                    .all(|(id, _)| available.contains(id))
            })
            .map(|reaction| reaction.id)
            .collect()
    }

    /// Hints unlocked so far for a locked recipe.
    pub fn visible_hints<'a>(&self, data: &'a ChemData, reaction: ReactionId) -> &'a [String] {
        let Entry::Locked { hints_revealed } = self.entry(reaction) else {
            return &[];
        };
        let hints = &data.reactions.get(reaction).hints;
        &hints[..hints_revealed.min(hints.len())]
    }

    // -- persistence --------------------------------------------------------

    /// Reaction *keys* rather than ids, because ids are positions in the data
    /// file: inserting a recipe would otherwise silently rewrite what a save
    /// says the chemist knows.
    fn to_save(&self, data: &ChemData) -> SaveData {
        let mut known = Vec::new();
        let mut hints = HashMap::new();
        for reaction in data.reactions.iter() {
            match self.entry(reaction.id) {
                Entry::Known => known.push(reaction.key.clone()),
                Entry::Locked { hints_revealed } if hints_revealed != FREE_HINTS => {
                    hints.insert(reaction.key.clone(), hints_revealed);
                }
                Entry::Locked { .. } => {}
            }
        }
        known.sort();
        SaveData {
            known,
            hints,
            research_points: self.research_points,
            dispenser_tier: self.dispenser_tier,
            mastery: self.mastery.clone(),
        }
    }

    fn from_save(data: &ChemData, save: SaveData) -> Self {
        let mut knowledge = Knowledge::new(data);
        knowledge.research_points = save.research_points;
        for key in &save.known {
            if let Some(reaction) = data.reactions.find(key) {
                knowledge.learn(reaction.id);
            }
        }
        for (key, revealed) in &save.hints {
            if let Some(reaction) = data.reactions.find(key) {
                if let Some(Entry::Locked { hints_revealed }) =
                    knowledge.entries.get_mut(&reaction.id)
                {
                    *hints_revealed = *revealed;
                }
            }
        }
        knowledge.dispenser_tier = save.dispenser_tier;
        knowledge.mastery = save.mastery;
        knowledge.mastery.restore_proof(data);
        knowledge
    }
}

/// A complete snapshot of what the lab knows.
///
/// Doubles as the save format and the co-op sync payload — they want exactly
/// the same thing, and having one representation means a save and a joining
/// client can never disagree about what "known" means.
#[derive(Serialize, Deserialize, Default, Clone)]
struct SaveData {
    #[serde(default)]
    mastery: mastery::Mastery,
    known: Vec<String>,
    #[serde(default)]
    hints: HashMap<String, usize>,
    #[serde(default)]
    research_points: u32,
    #[serde(default)]
    dispenser_tier: u32,
}

fn initialise_knowledge(mut commands: Commands, db: Res<ChemDb>, slot: Option<Res<SaveSlot>>) {
    // No slot is a guest: their notebook arrives from the host, and reading a
    // local save first would show them recipes this lab has not discovered.
    let loaded = slot.and_then(|slot| load_save(&db, &slot.knowledge_path()));
    let knowledge = match loaded {
        Some(loaded) => {
            info!(
                "resumed: {} of {} recipes, {} research",
                loaded.known_count(),
                db.reactions.recipe_count(),
                loaded.research_points
            );
            loaded
        }
        None => {
            let fresh = Knowledge::new(&db);
            info!(
                "new chemist: knows {} of {} recipes",
                fresh.known_count(),
                db.reactions.recipe_count()
            );
            fresh
        }
    };
    commands.insert_resource(knowledge);
}

fn load_save(db: &ChemDb, path: &Path) -> Option<Knowledge> {
    read_save(path).map(|save| Knowledge::from_save(db, save))
}

/// The notebook on disk, or `None` if there is not a readable one.
fn read_save(path: &Path) -> Option<SaveData> {
    // A corrupt save should cost the player their progress, not the session.
    match crate::saves::read_slot_text(path).map(|text| ron::from_str::<SaveData>(&text)) {
        Some(Ok(save)) => Some(save),
        Some(Err(error)) => {
            warn!("ignoring unreadable {}: {error}", path.display());
            None
        }
        None => None,
    }
}

/// How many recipes a save holds, for the menu's load list.
///
/// Reads the file rather than the live resource because the menu is listing
/// saves it has not opened — and it goes through the owning module so the
/// format stays in one place.
pub fn known_count_in(path: &Path) -> Option<usize> {
    Some(read_save(path)?.known.len())
}

fn persist_knowledge(db: Res<ChemDb>, knowledge: Res<Knowledge>, slot: Option<Res<SaveSlot>>) {
    if !knowledge.is_changed() {
        return;
    }
    let Some(slot) = slot else {
        return;
    };
    let save = knowledge.to_save(&db);
    let Ok(text) = ron::ser::to_string_pretty(&save, default_ron_config()) else {
        return;
    };
    slot.write_knowledge(&text);
}

fn default_ron_config() -> ron::ser::PrettyConfig {
    ron::ser::PrettyConfig::default()
}

/// Records any reaction the chemist manages to cause — but only from a
/// focused experiment, not a shotgun dump.
///
/// Making the thing *is* the discovery — there is no separate "confirm" step,
/// because a chemist who has just watched a beaker turn the right colour knows
/// perfectly well what they did. That reasoning breaks down once the beaker
/// holds more than a handful of unrelated reagents at once: nothing was
/// *understood*, something just happened to be in the mix. The chemistry
/// itself is never withheld — reactants still consume, products still form,
/// hazards still fire — only the "you now know this" credit is, when
/// [`CROWD_THRESHOLD`] is exceeded.
fn learn_from_experiments(
    db: Res<ChemDb>,
    mut knowledge: ResMut<Knowledge>,
    mut fired: MessageReader<ReactionsFired>,
    mut discovered: MessageWriter<RecipeDiscovered>,
    mut radio: ResMut<RadioLog>,
    station: Option<Res<crate::orders::StationData>>,
) {
    for event in fired.read() {
        if event.distinct_reagents > CROWD_THRESHOLD {
            // Only worth a line if something was actually missed — a crowded
            // beaker that only ever touches recipes already known costs
            // nothing, so nagging about it would just be noise.
            if event
                .reactions
                .iter()
                .any(|reaction| !knowledge.is_known(*reaction))
            {
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Lab,
                        "Too much going on in that beaker to tell what did what.",
                    )
                    .negative(),
                );
            }
            continue;
        }
        for reaction in &event.reactions {
            let Some(payback) = knowledge.discover(&db, *reaction) else {
                continue;
            };
            let name = product_name(&db, *reaction);
            info!("recipe discovered: {name} (+{payback} research)");
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    // The points are said out loud. A payback the player never
                    // sees arrive is indistinguishable from no payback at all,
                    // and this is the reward for the part of the job the game is
                    // actually about.
                    if payback > 0 {
                        format!(
                            "Method for {name} written up in the reference book. \
                         Research credits it at {payback} points."
                        )
                    } else {
                        format!("Method for {name} written up in the reference book.")
                    },
                )
                .positive(),
            );
            discovered.write(RecipeDiscovered { name });
            if let Some(station) = station.as_deref() {
                pay_milestones(&mut knowledge, &mut radio, &station.config);
            }
        }
    }
}

/// Pays whichever rung the book has just reached. Called once per discovery,
/// and a discovery raises the count by exactly one, so matching on equality
/// pays each rung once — see [`crate::orders::MilestoneDef`].
fn pay_milestones(
    knowledge: &mut Knowledge,
    radio: &mut RadioLog,
    config: &crate::orders::OrderConfig,
) {
    let known = knowledge.known_count();
    for milestone in config
        .milestones
        .iter()
        .filter(|milestone| milestone.recipes_known == known)
    {
        knowledge.award_research(milestone.research);
        let recalibrated = milestone.recalibration && knowledge.grant_upgrade();
        let mut rewards: Vec<String> = Vec::new();
        if milestone.research > 0 {
            rewards.push(format!("{} research", milestone.research));
        }
        if recalibrated {
            rewards.push("a free ChemMaster recalibration".into());
        }
        rewards.extend(
            milestone
                .unlocks
                .iter()
                .map(|kind| format!("{} now on the favors board", kind.label())),
        );
        let line = if rewards.is_empty() {
            milestone.radio.clone()
        } else {
            format!("{} ({})", milestone.radio, rewards.join(", "))
        };
        radio.push(RadioEntry::new(crate::radio::RadioChannel::Lab, line).positive());
    }
}

/// The whole notebook, pushed to clients whenever it changes.
///
/// Sent wholesale rather than as deltas: it is a few dozen short strings, and
/// a snapshot cannot drift out of step the way an incremental stream can if a
/// client joins mid-shift or misses an update.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct KnowledgeSync(SaveData);

fn broadcast_knowledge(
    db: Res<ChemDb>,
    knowledge: Res<Knowledge>,
    mut outgoing: MessageWriter<ToClients<KnowledgeSync>>,
) {
    if !knowledge.is_changed() {
        return;
    }
    outgoing.write(ToClients {
        // The host already holds the authoritative copy; echoing to it would
        // just overwrite the original with a copy of itself.
        targets: SendTargets::CLIENTS_ONLY,
        message: KnowledgeSync(knowledge.to_save(&db)),
    });
}

fn apply_knowledge(
    db: Res<ChemDb>,
    mut knowledge: ResMut<Knowledge>,
    mut incoming: MessageReader<KnowledgeSync>,
) {
    for sync in incoming.read() {
        *knowledge = Knowledge::from_save(&db, sync.0.clone());
    }
}

/// A recipe is named after what it makes — that is how the crew ask for it.
pub fn product_name(db: &ChemDb, reaction: ReactionId) -> String {
    let recipe = db.reactions.get(reaction);
    recipe
        .products
        .first()
        .map(|(id, _)| db.reagents.get(*id).name.clone())
        .unwrap_or_else(|| recipe.key.clone())
}

/// The headings a recipe files under in the reference book.
///
/// Same rule as [`product_name`]: a recipe *is* the thing it makes, so it is
/// filed wherever that reagent says it belongs. A reagent may name several —
/// tricordrazine appears under all four medical headings — and
/// `every_reaction_files_under_a_heading` guarantees this is never empty.
pub fn reaction_categories(db: &ChemDb, reaction: ReactionId) -> &[Category] {
    db.reactions
        .get(reaction)
        .products
        .first()
        .map(|(id, _)| db.reagents.get(*id).categories.as_slice())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> ChemData {
        ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    fn reaction_key(data: &ChemData, id: ReactionId) -> &str {
        &data.reactions.get(id).key
    }

    fn station_orders() -> crate::orders::OrderConfig {
        ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap()
    }

    #[test]
    fn each_discovery_milestone_pays_exactly_once() {
        let data = data();
        let config = station_orders();
        let mut knowledge = Knowledge::new(&data);
        let mut radio = RadioLog::default();
        let first = &config.milestones[0];
        let locked: Vec<_> = data
            .reactions
            .iter()
            .filter(|r| !knowledge.is_known(r.id))
            .map(|r| r.id)
            .take(first.recipes_known + 2 - knowledge.known_count())
            .collect();
        for id in locked {
            knowledge.learn(id);
            pay_milestones(&mut knowledge, &mut radio, &config);
        }
        assert!(knowledge.known_count() > first.recipes_known);
        assert_eq!(knowledge.research_points, first.research);
    }

    #[test]
    fn the_discovery_ladder_climbs_from_the_starting_book() {
        let config = station_orders();
        let mut previous = STARTING_RECIPES.len();
        for milestone in &config.milestones {
            assert!(
                milestone.recipes_known > previous,
                "rungs must strictly climb"
            );
            previous = milestone.recipes_known;
        }
        let mut unlocked: Vec<_> = config
            .milestones
            .iter()
            .flat_map(|m| m.unlocks.clone())
            .collect();
        let total = unlocked.len();
        unlocked.dedup();
        assert_eq!(unlocked.len(), total, "a requisition unlocks at one rung");
    }

    #[test]
    fn a_fresh_chemist_knows_only_the_starting_recipes() {
        let data = data();
        let knowledge = Knowledge::new(&data);
        assert_eq!(knowledge.known_count(), STARTING_RECIPES.len());
        for key in STARTING_RECIPES {
            let reaction = data.reactions.find(key).unwrap();
            assert!(knowledge.is_known(reaction.id), "{key} should be known");
        }
    }

    // -- dispenser tiers -----------------------------------------------------

    #[test]
    fn every_starting_ingredient_is_available_from_a_fresh_dispenser() {
        // Derived from the data rather than hardcoded, so a future edit to a
        // starting recipe cannot silently strand it behind a source mistake.
        let data = data();
        let knowledge = Knowledge::new(&data);
        for key in STARTING_RECIPES {
            let reaction = data.reactions.find(key).unwrap();
            for &(reagent, _) in reaction.reactants.iter().chain(reaction.catalysts.iter()) {
                assert!(
                    knowledge.is_reagent_unlocked(&data, reagent),
                    "'{}', needed by starting recipe '{key}', is unavailable",
                    data.reagents.get(reagent).key
                );
            }
        }
    }

    #[test]
    fn a_fresh_chemist_can_dispense_every_base_reagent() {
        let data = data();
        let knowledge = Knowledge::new(&data);
        let dispensable_count = data.reagents.dispensable().count();
        let unlocked_count = knowledge.dispensable(&data).len();
        assert_eq!(unlocked_count, dispensable_count);
    }

    #[test]
    fn the_dispenser_upgrade_track_buys_purity_and_never_stock() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let every_reagent = data.reagents.dispensable().count();

        // Tier 0 already reaches every reagent: the track sells quality.
        assert_eq!(knowledge.dispenser_tier(), 0);
        assert_eq!(knowledge.dispense_purity(), DISPENSE_PURITY[0]);
        assert_eq!(knowledge.dispensable(&data).len(), every_reagent);

        knowledge.award_research(1000);
        for tier in 0..Knowledge::max_dispenser_tier() {
            let cost = knowledge
                .next_upgrade_cost()
                .expect("a tier below the maximum must be purchasable");
            assert_eq!(cost, DISPENSER_TIER_COSTS[tier as usize]);
            let bank = knowledge.research_points;
            assert!(knowledge.buy_upgrade());
            assert_eq!(knowledge.research_points, bank - cost);
            assert_eq!(knowledge.dispenser_tier(), tier + 1);
            // Never a stock lock, at any tier.
            assert_eq!(knowledge.dispensable(&data).len(), every_reagent);
        }

        // Fully calibrated: nothing left to sell, and stock is clean.
        assert_eq!(knowledge.next_upgrade_cost(), None);
        assert!(!knowledge.buy_upgrade());
        assert_eq!(knowledge.dispense_purity(), 1.0);
    }

    #[test]
    fn an_unaffordable_upgrade_changes_nothing() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        knowledge.award_research(DISPENSER_TIER_COSTS[0] - 1);

        assert!(!knowledge.buy_upgrade());
        assert_eq!(knowledge.dispenser_tier(), 0);
        assert_eq!(knowledge.research_points, DISPENSER_TIER_COSTS[0] - 1);
        assert_eq!(knowledge.dispense_purity(), DISPENSE_PURITY[0]);
    }

    #[test]
    fn dispensed_purity_rises_with_every_tier_and_ends_clean() {
        // The whole point of the track: each tier is a real improvement, and
        // tier 0 sits above the dense band of authored `min_purity` gates so a
        // fresh save can still run single-step chemistry.
        // Tier 0 must clear the 0.70 gates, or a fresh save cannot run the
        // recipes those reactions gate at all.
        const { assert!(DISPENSE_PURITY[0] >= 0.75) };
        assert_eq!(*DISPENSE_PURITY.last().unwrap(), 1.0);
        assert_eq!(DISPENSE_PURITY.len(), DISPENSER_TIER_COSTS.len() + 1);
        for pair in DISPENSE_PURITY.windows(2) {
            assert!(pair[1] > pair[0], "purity must increase every tier");
        }
    }

    #[test]
    fn playtest_unlock_exposes_every_reagent_and_recipe_without_spending() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        knowledge.award_research(7);

        knowledge.unlock_all(&data);

        assert_eq!(knowledge.research_points, 7);
        // The playtest switch tops out the column too, so sandbox stock is
        // clean rather than tier-0 quality.
        assert_eq!(knowledge.next_upgrade_cost(), None);
        assert_eq!(knowledge.dispense_purity(), 1.0);
        assert_eq!(knowledge.known_count(), data.reactions.recipe_count());
        assert!(data
            .reagents
            .dispensable()
            .all(|reagent| knowledge.is_reagent_unlocked(&data, reagent.id)));
    }

    #[test]
    fn a_remedy_is_within_reach_only_once_its_answer_is_one_experiment_away() {
        use crate::orders::{Need, Remedy};
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        // Diphenhydramine sits behind ammonia, diethylamine and oil.
        assert!(!knowledge.within_reach(&data, Remedy::Treat(Need::Allergy)));
        assert!(
            knowledge.within_reach(&data, Remedy::Pesticide),
            "sulfur is stock"
        );
        assert!(
            knowledge.within_reach(&data, Remedy::Treat(Need::Breathing)),
            "dexalin is one catalysed step"
        );
        for key in ["ammonia", "diethylamine", "oil"] {
            knowledge.learn(data.reactions.find(key).unwrap().id);
        }
        assert!(knowledge.within_reach(&data, Remedy::Treat(Need::Allergy)));
    }

    #[test]
    fn development_preview_stops_at_one_upgrade_and_one_unknown_recipe() {
        let data = data();
        let knowledge = Knowledge::new(&data);
        let preview = knowledge.development_reagents(&data);

        assert!(preview.contains(&data.reagent("bicaridine")));
        assert!(!preview.contains(&data.reagent("mannitol")));
        assert!(!preview.contains(&data.reagent("inaprovaline")));
        assert!(preview.contains(&data.reagent("dermaline")));
        assert!(preview.contains(&data.reagent("hyronalin")));
    }

    #[test]
    fn external_sources_advance_the_same_dependency_frontier_as_chemmaster5000_stock() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let carpotoxin = data.reagent("carpotoxin");
        let cryptobiolin = data.reactions.find("cryptobiolin").unwrap().id;
        let rezadone = data.reactions.find("rezadone").unwrap().id;

        assert!(knowledge.available_reagents(&data).contains(&carpotoxin));
        assert!(knowledge.frontier(&data).contains(&cryptobiolin));
        assert!(!knowledge.frontier(&data).contains(&rezadone));

        knowledge.learn(cryptobiolin);
        assert!(knowledge.frontier(&data).contains(&rezadone));
    }

    #[test]
    fn base_reagent_access_survives_a_save_round_trip() {
        let data = data();
        let original = Knowledge::new(&data);
        let hydrogen = data.reagent("hydrogen");
        let text = ron::ser::to_string(&original.to_save(&data)).unwrap();
        let restored = Knowledge::from_save(&data, ron::from_str(&text).unwrap());

        assert!(restored.is_reagent_unlocked(&data, hydrogen));
        // A fresh career starts at the bottom of the column, with the first
        // recalibration still to buy.
        assert_eq!(restored.dispenser_tier(), 0);
        assert_eq!(restored.next_upgrade_cost(), Some(DISPENSER_TIER_COSTS[0]));
    }

    #[test]
    fn a_purchased_tier_survives_a_save_round_trip() {
        // `dispenser_tier` is an existing save field reused for purity, so an
        // old career loads at tier 0 and a new one keeps what it paid for —
        // neither needs migration data.
        let data = data();
        let mut original = Knowledge::new(&data);
        original.award_research(1000);
        assert!(original.buy_upgrade());
        assert!(original.buy_upgrade());

        let text = ron::ser::to_string(&original.to_save(&data)).unwrap();
        let restored = Knowledge::from_save(&data, ron::from_str(&text).unwrap());

        assert_eq!(restored.dispenser_tier(), 2);
        assert_eq!(restored.dispense_purity(), DISPENSE_PURITY[2]);
        assert_eq!(restored.research_points, original.research_points);
    }

    fn learn_app() -> App {
        let data = data();
        let mut app = App::new();
        app.insert_resource(Knowledge::new(&data))
            .insert_resource(ChemDb(data))
            .init_resource::<RadioLog>()
            .add_message::<ReactionsFired>()
            .add_message::<RecipeDiscovered>()
            .add_systems(Update, learn_from_experiments);
        app
    }

    #[test]
    fn a_crowded_experiment_teaches_nothing_but_a_focused_one_does() {
        let mut app = learn_app();
        let bicaridine = app
            .world()
            .resource::<ChemDb>()
            .reactions
            .find("bicaridine")
            .unwrap()
            .id;
        let dexalin = app
            .world()
            .resource::<ChemDb>()
            .reactions
            .find("dexalin")
            .unwrap()
            .id;

        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: Vec::new(),
            source: None,
            reactions: vec![bicaridine],
            container: Entity::PLACEHOLDER,
            effects: Vec::new(),
            distinct_reagents: CROWD_THRESHOLD + 1,
        });
        app.update();
        assert!(
            !app.world().resource::<Knowledge>().is_known(bicaridine),
            "a beaker crowded past the threshold should teach nothing"
        );

        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: Vec::new(),
            source: None,
            reactions: vec![dexalin],
            container: Entity::PLACEHOLDER,
            effects: Vec::new(),
            distinct_reagents: CROWD_THRESHOLD,
        });
        app.update();
        assert!(
            app.world().resource::<Knowledge>().is_known(dexalin),
            "exactly at the threshold should still count as focused"
        );
    }

    #[test]
    fn every_reactions_reactant_and_catalyst_count_fits_under_the_crowd_threshold() {
        // The property `CROWD_THRESHOLD` actually depends on: no single
        // reaction should ever need more distinct reagents than the
        // threshold allows, or a chemist could never legitimately reach it
        // in one focused experiment. If a future recipe needs more, this is
        // the test that should fail — raise the threshold deliberately
        // rather than let discovery quietly go dead for one recipe.
        let data = data();
        for reaction in data.reactions.iter() {
            let count = reaction.reactants.len() + reaction.catalysts.len();
            assert!(
                count <= CROWD_THRESHOLD,
                "'{}' needs {count} distinct reagents at once, over the crowd threshold of {CROWD_THRESHOLD}",
                reaction.key
            );
        }
    }

    #[test]
    fn the_frontier_is_exactly_what_one_experiment_could_reach() {
        let data = data();
        let knowledge = Knowledge::new(&data);
        let mut frontier: Vec<&str> = knowledge
            .frontier(&data)
            .into_iter()
            .map(|id| reaction_key(&data, id))
            .collect();
        frontier.sort();

        assert!(frontier.contains(&"bicaridine"));
        assert!(frontier.contains(&"chlorine_trifluoride"));
        assert!(frontier.contains(&"morphine"));
        assert!(
            !frontier.contains(&"rdx"),
            "deep products still require learned intermediates"
        );
    }

    #[test]
    fn simulated_saves_reach_every_recipe_without_a_progression_stall() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let milestones = [
            STARTING_RECIPES.len(),
            12.min(data.reactions.recipe_count()),
            24.min(data.reactions.recipe_count()),
            36.min(data.reactions.recipe_count()),
            data.reactions.recipe_count(),
        ];

        for target in milestones {
            while knowledge.known_count() < target {
                let mut frontier = knowledge.frontier(&data);
                frontier.sort_by_key(|id| reaction_key(&data, *id).to_string());
                let next = frontier.first().copied().unwrap_or_else(|| {
                    panic!(
                        "career stalled at {} of {} recorded methods",
                        knowledge.known_count(),
                        data.reactions.recipe_count()
                    )
                });
                knowledge.learn(next);
            }

            let saved = ron::ser::to_string(&knowledge.to_save(&data)).unwrap();
            knowledge = Knowledge::from_save(&data, ron::from_str(&saved).unwrap());
            assert_eq!(knowledge.known_count(), target);
            if target < data.reactions.recipe_count() {
                assert!(
                    !knowledge.frontier(&data).is_empty(),
                    "save at {target} methods has no next frontier"
                );
            }
        }

        assert_eq!(knowledge.known_count(), data.reactions.recipe_count());
        assert!(knowledge.frontier(&data).is_empty());
    }

    #[test]
    fn learning_a_recipe_opens_the_next_one_up() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let hyronalin = data.reactions.find("hyronalin").unwrap().id;

        assert!(
            !knowledge
                .frontier(&data)
                .iter()
                .any(|id| reaction_key(&data, *id) == "arithrazine"),
            "arithrazine is out of reach before hyronalin"
        );

        assert!(knowledge.learn(hyronalin), "learning it should be news");
        assert!(!knowledge.learn(hyronalin), "learning it twice should not");

        assert!(
            knowledge
                .frontier(&data)
                .iter()
                .any(|id| reaction_key(&data, *id) == "arithrazine"),
            "arithrazine becomes reachable once hyronalin is known"
        );
    }

    #[test]
    fn hints_must_be_paid_for() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let bicaridine = data.reactions.find("bicaridine").unwrap().id;

        assert_eq!(knowledge.visible_hints(&data, bicaridine).len(), FREE_HINTS);
        assert!(
            !knowledge.buy_hint(&data, bicaridine),
            "cannot buy a hint with no research"
        );

        knowledge.award_research(HINT_COST);
        assert!(knowledge.buy_hint(&data, bicaridine));
        assert_eq!(knowledge.research_points, 0);
        assert_eq!(
            knowledge.visible_hints(&data, bicaridine).len(),
            FREE_HINTS + 1
        );
    }

    #[test]
    fn buying_past_the_last_hint_costs_nothing() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let bicaridine = data.reactions.find("bicaridine").unwrap().id;
        knowledge.award_research(50);

        while knowledge.hint_available(&data, bicaridine) {
            assert!(knowledge.buy_hint(&data, bicaridine));
        }
        let spent = 50 - knowledge.research_points;

        // The button must go dead rather than quietly draining points.
        assert!(!knowledge.buy_hint(&data, bicaridine));
        assert_eq!(50 - knowledge.research_points, spent);
        let all = &data.reactions.get(bicaridine).hints;
        assert_eq!(knowledge.visible_hints(&data, bicaridine).len(), all.len());
    }

    #[test]
    fn working_a_recipe_out_pays_back_every_hint_that_was_never_bought() {
        // The whole point of the payback: deduce it at the bench and you keep
        // what the notebook would have charged to spell it out for you.
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let bicaridine = data.reactions.find("bicaridine").unwrap().id;
        let hints = data.reactions.get(bicaridine).hints.len();

        assert_eq!(
            knowledge.discover(&data, bicaridine),
            Some((hints - FREE_HINTS) as u32 * HINT_COST)
        );
        assert_eq!(
            knowledge.research_points,
            (hints - FREE_HINTS) as u32 * HINT_COST
        );
        assert!(knowledge.is_known(bicaridine));
    }

    #[test]
    fn a_recipe_half_bought_pays_back_only_what_is_left() {
        // Buying hints is spending the payback in advance, not stacking with
        // it — otherwise the cheapest route to research would be to buy every
        // hint and then discover the recipe anyway.
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let bicaridine = data.reactions.find("bicaridine").unwrap().id;

        knowledge.award_research(HINT_COST);
        assert!(knowledge.buy_hint(&data, bicaridine));
        assert_eq!(knowledge.research_points, 0);

        let hints = data.reactions.get(bicaridine).hints.len();
        let left = (hints - FREE_HINTS - 1) as u32 * HINT_COST;
        assert_eq!(knowledge.discover(&data, bicaridine), Some(left));
        assert_eq!(knowledge.research_points, left);
    }

    #[test]
    fn rediscovering_a_known_recipe_pays_nothing() {
        // A beaker that makes inaprovaline again on every batch must not be a
        // research fountain.
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let inaprovaline = data.reactions.find("inaprovaline").unwrap().id;

        assert_eq!(knowledge.discover(&data, inaprovaline), None);
        assert_eq!(knowledge.research_points, 0);

        let bicaridine = data.reactions.find("bicaridine").unwrap().id;
        knowledge.discover(&data, bicaridine);
        let banked = knowledge.research_points;
        assert_eq!(knowledge.discover(&data, bicaridine), None);
        assert_eq!(
            knowledge.research_points, banked,
            "paid once, not per batch"
        );
    }

    #[test]
    fn a_stronger_chemical_pays_more_research_than_the_bare_minimum() {
        let data = data();
        let hyronalin = data.reagents.get(data.reagent("hyronalin")).potency;
        let arithrazine = data.reagents.get(data.reagent("arithrazine")).potency;

        // The weakest answer in a category still pays exactly what every
        // delivery used to, so nothing regressed by adding the scale.
        assert_eq!(research_for_delivery(hyronalin), RESEARCH_PER_SUCCESS);
        assert!(
            research_for_delivery(arithrazine) > research_for_delivery(hyronalin),
            "the harder anti-rad has to be worth reaching for"
        );
        // Illicit reagents and precursors carry no potency at all and must
        // still pay something, or an antagonist delivery would be free.
        assert_eq!(research_for_delivery(0), RESEARCH_PER_SUCCESS);
    }

    #[test]
    fn timed_order_reachability_requires_external_stock_to_physically_exist() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        knowledge.unlock_all(&data);
        let rezadone = data.reagent("rezadone");
        let regenerative = data.reagent("regenerative_jelly");
        let carpotoxin = data.reagent("carpotoxin");
        let omnizine = data.reagent("omnizine");
        let slime_jelly = data.reagent("slime_jelly");

        let no_delivery = knowledge.available_reagents_with_inventory(&data, []);
        assert!(!no_delivery.contains(&rezadone));
        assert!(!no_delivery.contains(&regenerative));

        let with_koibean = knowledge.available_reagents_with_inventory(&data, [carpotoxin]);
        assert!(with_koibean.contains(&rezadone));

        let only_half_the_jelly_sources =
            knowledge.available_reagents_with_inventory(&data, [omnizine]);
        assert!(!only_half_the_jelly_sources.contains(&regenerative));
        let both_jelly_sources =
            knowledge.available_reagents_with_inventory(&data, [omnizine, slime_jelly]);
        assert!(both_jelly_sources.contains(&regenerative));
    }

    #[test]
    fn impure_deliveries_pay_less_research_without_stalling_progression() {
        assert_eq!(research_for_delivery_at_purity(3, 1.0), 3);
        assert_eq!(research_for_delivery_at_purity(3, 0.5), 2);
        assert_eq!(research_for_delivery_at_purity(1, 0.1), 1);
    }

    #[test]
    fn known_recipes_expose_no_hints_and_cannot_be_researched() {
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        let inaprovaline = data.reactions.find("inaprovaline").unwrap().id;
        knowledge.award_research(5);

        assert!(knowledge.visible_hints(&data, inaprovaline).is_empty());
        assert!(!knowledge.hint_available(&data, inaprovaline));
        assert!(!knowledge.buy_hint(&data, inaprovaline));
        assert_eq!(knowledge.research_points, 5);
    }

    #[test]
    fn a_save_round_trips_through_reaction_keys() {
        let data = data();
        let mut original = Knowledge::new(&data);
        let bicaridine = data.reactions.find("bicaridine").unwrap().id;
        let dermaline = data.reactions.find("dermaline").unwrap().id;

        original.learn(bicaridine);
        original.award_research(4);
        assert!(original.buy_hint(&data, dermaline));

        let text = ron::ser::to_string(&original.to_save(&data)).unwrap();
        let restored = Knowledge::from_save(&data, ron::from_str(&text).unwrap());

        assert!(restored.is_known(bicaridine));
        assert_eq!(restored.known_count(), original.known_count());
        assert_eq!(restored.research_points, 4 - HINT_COST);
        assert_eq!(
            restored.visible_hints(&data, dermaline).len(),
            FREE_HINTS + 1
        );
    }

    #[test]
    fn a_save_survives_recipes_being_added_to_the_data_file() {
        // Saves store keys, not indices, so shifting the reaction list must
        // not turn "knows bicaridine" into "knows whatever is at slot 3".
        let data = data();
        let mut knowledge = Knowledge::new(&data);
        knowledge.learn(data.reactions.find("tricordrazine").unwrap().id);
        let save = knowledge.to_save(&data);

        assert!(save.known.contains(&"tricordrazine".to_string()));
        assert!(!save.known.iter().any(|key| key.parse::<u32>().is_ok()));
    }
}
