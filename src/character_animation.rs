//! Shared, local character presentation. Chemistry and navigation own the body;
//! this module only chooses and loads the clips played by its visual children.
use bevy::{
    animation::{graph::AnimationMask, AnimationTargetId},
    asset::LoadState,
    gltf::{Gltf, GltfNode},
    prelude::*,
};
use chem_sim::{Bloodstream, StatusKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum CharacterAnimation {
    Idle,
    Stimulated,
    Sedated,
    Unsteady,
    Collapsed,
    Walk,
    WalkDrunk,
    Working,
    Sitting,
    Apply,
    Charge,
    CultAttack,
    CultNotice,
    Pour,
    Stagger,
    Shiver,
    WalkShiver,
    Suspicious,
    WalkSuspicious,
    HotFoot,
    WalkHotFoot,
    TrackingNothing,
    WalkTrackingNothing,
    Giddy,
    WalkGiddy,
    Cough,
    WalkCough,
    WalkStimulated,
    WalkSedated,
    // One arm each, layered over whatever else is playing: see `HOLD_NODES`.
    HoldR,
    HoldL,
    Punch,
    Splash,
    Inject,
    // The first-person viewmodel's own takes, posed to be seen from the eye.
    FpHoldR,
    FpHoldL,
    FpPunch,
    FpSplash,
    FpInject,
    // The same gestures made with the left hand.
    PunchL,
    SplashL,
    InjectL,
    FpPunchL,
    FpSplashL,
    FpInjectL,
    // A batch agitated in the hand, swirled in place of that arm's hold.
    SwirlR,
    SwirlL,
    FpSwirlR,
    FpSwirlL,
}

impl CharacterAnimation {
    pub const ALL: [Self; 49] = [
        Self::Idle,
        Self::Stimulated,
        Self::Sedated,
        Self::Unsteady,
        Self::Collapsed,
        Self::Walk,
        Self::WalkDrunk,
        Self::Working,
        Self::Sitting,
        Self::Apply,
        Self::Charge,
        Self::CultAttack,
        Self::CultNotice,
        Self::Pour,
        Self::Stagger,
        Self::Shiver,
        Self::WalkShiver,
        Self::Suspicious,
        Self::WalkSuspicious,
        Self::HotFoot,
        Self::WalkHotFoot,
        Self::TrackingNothing,
        Self::WalkTrackingNothing,
        Self::Giddy,
        Self::WalkGiddy,
        Self::Cough,
        Self::WalkCough,
        Self::WalkStimulated,
        Self::WalkSedated,
        Self::HoldR,
        Self::HoldL,
        Self::Punch,
        Self::Splash,
        Self::Inject,
        Self::FpHoldR,
        Self::FpHoldL,
        Self::FpPunch,
        Self::FpSplash,
        Self::FpInject,
        Self::PunchL,
        Self::SplashL,
        Self::InjectL,
        Self::FpPunchL,
        Self::FpSplashL,
        Self::FpInjectL,
        Self::SwirlR,
        Self::SwirlL,
        Self::FpSwirlR,
        Self::FpSwirlL,
    ];
    pub const COUNT: usize = Self::ALL.len();

    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Stimulated => "Stimulated",
            Self::Sedated => "Sedated",
            Self::Unsteady => "Unsteady",
            Self::Collapsed => "Collapsed",
            Self::Walk => "Walk",
            Self::WalkDrunk => "WalkDrunk",
            Self::Working => "Working",
            Self::Sitting => "Sitting",
            Self::Apply => "Apply",
            Self::Charge => "Charge",
            Self::CultAttack => "CultAttack",
            Self::CultNotice => "CultNotice",
            Self::Pour => "Pour",
            Self::Stagger => "Stagger",
            Self::Shiver => "Shiver",
            Self::WalkShiver => "WalkShiver",
            Self::Suspicious => "Suspicious",
            Self::WalkSuspicious => "WalkSuspicious",
            Self::HotFoot => "HotFoot",
            Self::WalkHotFoot => "WalkHotFoot",
            Self::TrackingNothing => "TrackingNothing",
            Self::WalkTrackingNothing => "WalkTrackingNothing",
            Self::Giddy => "Giddy",
            Self::WalkGiddy => "WalkGiddy",
            Self::Cough => "Cough",
            Self::WalkCough => "WalkCough",
            Self::WalkStimulated => "WalkStimulated",
            Self::WalkSedated => "WalkSedated",
            Self::HoldR => "HoldR",
            Self::HoldL => "HoldL",
            Self::Punch => "Punch",
            Self::Splash => "Splash",
            Self::Inject => "Inject",
            Self::FpHoldR => "FpHoldR",
            Self::FpHoldL => "FpHoldL",
            Self::FpPunch => "FpPunch",
            Self::FpSplash => "FpSplash",
            Self::FpInject => "FpInject",
            Self::PunchL => "PunchL",
            Self::SplashL => "SplashL",
            Self::InjectL => "InjectL",
            Self::FpPunchL => "FpPunchL",
            Self::FpSplashL => "FpSplashL",
            Self::FpInjectL => "FpInjectL",
            Self::SwirlR => "SwirlR",
            Self::SwirlL => "SwirlL",
            Self::FpSwirlR => "FpSwirlR",
            Self::FpSwirlL => "FpSwirlL",
        }
    }

    fn source(self) -> usize {
        match self {
            Self::Apply
            | Self::Charge
            | Self::CultAttack
            | Self::CultNotice
            | Self::Pour
            | Self::Stagger
            | Self::HoldR
            | Self::HoldL
            | Self::Punch
            | Self::Splash
            | Self::Inject
            | Self::FpHoldR
            | Self::FpHoldL
            | Self::FpPunch
            | Self::FpSplash
            | Self::FpInject
            | Self::PunchL
            | Self::SplashL
            | Self::InjectL
            | Self::FpPunchL
            | Self::FpSplashL
            | Self::FpInjectL
            | Self::SwirlR
            | Self::SwirlL
            | Self::FpSwirlR
            | Self::FpSwirlL => 1,
            Self::Shiver
            | Self::WalkShiver
            | Self::Suspicious
            | Self::WalkSuspicious
            | Self::HotFoot
            | Self::WalkHotFoot
            | Self::TrackingNothing
            | Self::WalkTrackingNothing
            | Self::Giddy
            | Self::WalkGiddy
            | Self::Cough
            | Self::WalkCough
            | Self::Stimulated
            | Self::WalkStimulated
            | Self::Sedated
            | Self::WalkSedated
            | Self::Unsteady
            | Self::WalkDrunk => 2,
            _ => 0,
        }
    }

    fn fallback(self) -> &'static str {
        match self {
            Self::Walk
            | Self::WalkDrunk
            | Self::WalkShiver
            | Self::WalkSuspicious
            | Self::WalkHotFoot
            | Self::WalkTrackingNothing
            | Self::WalkGiddy
            | Self::WalkCough
            | Self::WalkStimulated
            | Self::WalkSedated => "Walk",
            _ => "Idle",
        }
    }

    pub fn authored_symptom(self) -> Option<StatusKind> {
        match self {
            Self::Shiver | Self::WalkShiver => Some(StatusKind::Chilled),
            Self::Suspicious | Self::WalkSuspicious => Some(StatusKind::Paranoid),
            Self::HotFoot | Self::WalkHotFoot => Some(StatusKind::Burning),
            Self::TrackingNothing | Self::WalkTrackingNothing => Some(StatusKind::Hallucinating),
            Self::Giddy | Self::WalkGiddy => Some(StatusKind::Euphoric),
            Self::Cough | Self::WalkCough => Some(StatusKind::Choking),
            Self::Stimulated | Self::WalkStimulated => Some(StatusKind::Hastened),
            Self::Sedated | Self::WalkSedated => Some(StatusKind::Sedated),
            Self::Unsteady | Self::WalkDrunk => Some(StatusKind::Drunk),
            _ => None,
        }
    }
}

/// The hold layer's mask groups. A target in no group is never masked, so the
/// rest of the body needs a group of its own for a hold to leave it alone.
const RIGHT_ARM: u32 = 0;
const LEFT_ARM: u32 = 1;
const BODY: u32 = 2;
const ARM_BONES: [&str; 5] = ["clavicle", "upper_arm", "forearm", "wrist", "hand"];

fn mask_group(joint: &str) -> u32 {
    match joint.rsplit_once('.') {
        Some((bone, "R")) if ARM_BONES.contains(&bone) => RIGHT_ARM,
        Some((bone, "L")) if ARM_BONES.contains(&bone) => LEFT_ARM,
        _ => BODY,
    }
}

/// What each hold clip may touch: its own arm, and nothing else. Played at a
/// heavy weight beside the main clip, a hold then wins that arm outright —
/// blending normalises weights — and never reaches the walking legs.
const HOLD_NODES: [(CharacterAnimation, u32); 8] = [
    (CharacterAnimation::HoldR, RIGHT_ARM),
    (CharacterAnimation::HoldL, LEFT_ARM),
    (CharacterAnimation::FpHoldR, RIGHT_ARM),
    (CharacterAnimation::FpHoldL, LEFT_ARM),
    (CharacterAnimation::SwirlR, RIGHT_ARM),
    (CharacterAnimation::SwirlL, LEFT_ARM),
    (CharacterAnimation::FpSwirlR, RIGHT_ARM),
    (CharacterAnimation::FpSwirlL, LEFT_ARM),
];

/// Every joint under the rig's root, named the way `bevy_gltf` names an
/// animation target: the path of node names down from the animation root.
fn rig_targets(gltf: &Gltf, nodes: &Assets<GltfNode>) -> Vec<(AnimationTargetId, u32)> {
    let Some(root) = gltf
        .named_nodes
        .get("CharacterRig")
        .and_then(|root| nodes.get(root))
    else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    let mut open = vec![(root, vec![Name::new(root.name.clone())])];
    while let Some((node, path)) = open.pop() {
        targets.push((
            AnimationTargetId::from_names(path.iter()),
            mask_group(&node.name),
        ));
        for child in node.children.iter().filter_map(|child| nodes.get(child)) {
            let mut path = path.clone();
            path.push(Name::new(child.name.clone()));
            open.push((child, path));
        }
    }
    targets
}

/// How hard a hold clip leans on its arm. Blending normalises weights, so a
/// hold this much heavier than the one main clip all but owns the arm.
const HOLD_WEIGHT: f32 = 25.0;
/// Weight per second: a hold eases in and out over a fifth of a second.
const HOLD_EASE: f32 = HOLD_WEIGHT * 5.0;

impl CharacterAnimation {
    /// The arm a one-off gesture uses, `0` right and `1` left, which lets go
    /// of its hold for it while the other keeps its grip. Only punch, splash
    /// and inject come in both hands; every other gesture is right-handed.
    fn acting_arm(self) -> Option<usize> {
        match self {
            Self::PunchL
            | Self::SplashL
            | Self::InjectL
            | Self::FpPunchL
            | Self::FpSplashL
            | Self::FpInjectL => Some(1),
            Self::Apply
            | Self::Charge
            | Self::CultAttack
            | Self::CultNotice
            | Self::Pour
            | Self::Stagger
            | Self::Punch
            | Self::Splash
            | Self::Inject
            | Self::FpPunch
            | Self::FpSplash
            | Self::FpInject => Some(0),
            _ => None,
        }
    }
}

/// Which of `owner`'s hands hold something, `[right, left]`. An item held
/// with no slot yet — mid-pickup, or in a crew member's arms — is in the
/// right, the same guess `stagecraft::animate_items` makes.
pub(crate) fn hands_full<'a>(
    owner: Entity,
    held: impl IntoIterator<
        Item = (
            &'a crate::containers::HeldBy,
            Option<&'a crate::containers::InventorySlot>,
        ),
    >,
) -> [bool; 2] {
    let mut full = [false; 2];
    for (holder, slot) in held {
        if holder.0 != owner {
            continue;
        }
        match slot.and_then(|slot| slot.slot.hand()) {
            Some(crate::containers::Hand::Left) => full[1] = true,
            _ => full[0] = true,
        }
    }
    full
}

/// Which arm, `0` right and `1` left, is swirling a batch: the one holding
/// the beaker that `owner`'s in-hand agitation is stepping. A Mixing Chamber
/// carries its own run and swirls nothing.
pub(crate) fn swirling_arm(
    owner: Entity,
    run: Option<&crate::machines::AgitationRun>,
    held: &Query<(
        &crate::containers::HeldBy,
        Option<&crate::containers::InventorySlot>,
    )>,
) -> Option<usize> {
    let (holder, slot) = held.get(run?.destination).ok()?;
    if holder.0 != owner {
        return None;
    }
    Some(match slot.and_then(|slot| slot.slot.hand()) {
        Some(crate::containers::Hand::Left) => 1,
        _ => 0,
    })
}

/// Keeps both arms' hold layer running beside the main clip. Each arm eases
/// up to full weight while its hand is full and the body is free to hold it,
/// and down to nothing otherwise; the arm named by `swirling` plays its swirl
/// in place of its hold. `first_person` picks the viewmodel's `Fp` takes.
pub(crate) fn drive_holds(
    player: &mut AnimationPlayer,
    nodes: &CharacterNodes,
    first_person: bool,
    full: [bool; 2],
    swirling: Option<usize>,
    main: CharacterAnimation,
    dt: f32,
) {
    use CharacterAnimation as A;
    let (holds, swirls) = if first_person {
        ([A::FpHoldR, A::FpHoldL], [A::FpSwirlR, A::FpSwirlL])
    } else {
        ([A::HoldR, A::HoldL], [A::SwirlR, A::SwirlL])
    };
    let free = !matches!(main, A::Collapsed | A::Sitting);
    for arm in 0..2 {
        let holding = full[arm] && free && main.acting_arm() != Some(arm);
        let swirl = holding && swirling == Some(arm);
        let weight = |on: bool| if on { HOLD_WEIGHT } else { 0.0 };
        ease_layer(
            player,
            nodes[holds[arm] as usize],
            weight(holding && !swirl),
            dt,
        );
        ease_layer(player, nodes[swirls[arm] as usize], weight(swirl), dt);
    }
}

fn ease_layer(player: &mut AnimationPlayer, node: AnimationNodeIndex, target: f32, dt: f32) {
    if !player.is_playing_animation(node) {
        // A freshly started clip weighs 1.0; from nothing, it eases in.
        player.play(node).repeat().set_weight(0.0);
    }
    let Some(active) = player.animation_mut(node) else {
        return;
    };
    let step = HOLD_EASE * dt;
    let weight = active.weight() + (target - active.weight()).clamp(-step, step);
    active.set_weight(weight);
}

/// Standard clips first, followed by the matching mild variants. Non-symptom
/// entries in the second half alias the same clip so indices remain stable.
pub(crate) type CharacterNodes = [AnimationNodeIndex; CharacterAnimation::COUNT * 2];

/// Lives on the gameplay entity, but is local-only metadata, never replicated.
/// FX uses it to avoid adding a second whole-body tremor to an authored symptom.
#[derive(Component, Default)]
pub(crate) struct PresentedSymptom(pub Option<StatusKind>);

#[derive(Component)]
struct PendingCharacterGraph {
    sources: [Handle<Gltf>; 3],
    graph: Handle<AnimationGraph>,
}

pub(crate) struct CharacterAnimationPlugin;
impl Plugin for CharacterAnimationPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, finish_character_graphs);
    }
}

/// Stable node order, resolved from names after the GLBs load. Callers can attach
/// their graph immediately; all three character types use this same manifest.
pub(crate) fn load_character_graph(
    commands: &mut Commands,
    server: &AssetServer,
    graphs: &mut Assets<AnimationGraph>,
    model: &'static str,
) -> (Handle<AnimationGraph>, CharacterNodes) {
    let (graph, nodes) = AnimationGraph::from_clips(
        (0..CharacterAnimation::COUNT * 2).map(|_| Handle::<AnimationClip>::default()),
    );
    let graph = graphs.add(graph);
    commands.spawn((
        PendingCharacterGraph {
            sources: [
                server.load(model),
                server.load("3dassets/glb/chem_actions.glb"),
                server.load("3dassets/glb/chem_effects.glb"),
            ],
            graph: graph.clone(),
        },
        crate::until_we_leave_the_lab(),
    ));
    (
        graph,
        nodes
            .try_into()
            .expect("two graph nodes per character animation"),
    )
}

fn named_clip(
    animation: CharacterAnimation,
    sources: &[Option<&Gltf>; 3],
) -> (Handle<AnimationClip>, bool) {
    if let Some(clip) =
        sources[animation.source()].and_then(|gltf| gltf.named_animations.get(animation.name()))
    {
        return (clip.clone(), false);
    }
    let fallback = sources[0].and_then(|gltf| {
        gltf.named_animations
            .get(animation.fallback())
            .or_else(|| gltf.named_animations.get("Idle"))
    });
    (fallback.cloned().unwrap_or_default(), true)
}

fn mild_clip(animation: CharacterAnimation, sources: &[Option<&Gltf>; 3]) -> Handle<AnimationClip> {
    if animation.authored_symptom().is_some() {
        if let Some(clip) = sources[2].and_then(|gltf| {
            gltf.named_animations
                .get(format!("{}Mild", animation.name()).as_str())
        }) {
            return clip.clone();
        }
    }
    named_clip(animation, sources).0
}

fn finish_character_graphs(
    mut commands: Commands,
    server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    gltf_nodes: Res<Assets<GltfNode>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    pending: Query<(Entity, &PendingCharacterGraph)>,
) {
    for (entity, pending) in &pending {
        if pending.sources.iter().any(|handle| {
            gltfs.get(handle).is_none()
                && !matches!(
                    server.get_load_state(handle.id()),
                    Some(LoadState::Failed(_))
                )
        }) {
            continue;
        }
        let sources = pending.sources.each_ref().map(|handle| gltfs.get(handle));
        let clips = CharacterAnimation::ALL.map(|animation| {
            let (clip, missing) = named_clip(animation, &sources);
            if missing {
                warn!(
                    "Character animation {} missing from {:?}; falling back to {}",
                    animation.name(),
                    pending.sources[animation.source()].path(),
                    animation.fallback()
                );
            }
            clip
        });
        if let Some(mut graph) = graphs.get_mut(&pending.graph) {
            let mild = CharacterAnimation::ALL.map(|animation| mild_clip(animation, &sources));
            let (mut built, nodes) = AnimationGraph::from_clips(clips.into_iter().chain(mild));
            let targets = sources[0].map_or_else(Vec::new, |gltf| rig_targets(gltf, &gltf_nodes));
            if !targets.iter().any(|(_, group)| *group == RIGHT_ARM) {
                warn!(
                    "No arm joints under CharacterRig in {:?}; held items will not raise an arm",
                    pending.sources[0].path()
                );
            }
            for (target, group) in targets {
                built.add_target_to_mask_group(target, group);
            }
            for (hold, arm) in HOLD_NODES {
                let everything: AnimationMask = (1 << RIGHT_ARM) | (1 << LEFT_ARM) | (1 << BODY);
                built[nodes[hold as usize]].mask = everything & !(1 << arm);
            }
            *graph = built;
        }
        commands.entity(entity).despawn();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CharacterPosture {
    #[default]
    Standing,
    Sitting,
    Lying,
}

#[derive(Default)]
pub(crate) struct AnimationContext {
    pub moving: bool,
    pub collapsed: bool,
    pub posture: CharacterPosture,
    pub action: Option<CharacterAnimation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reaction {
    HotFoot,
    TrackingNothing,
    Giddy,
    Cough,
    Sedated,
    Unsteady,
    Shiver,
    Suspicious,
    Stimulated,
}

impl Reaction {
    fn strength(self, blood: &Bloodstream) -> f32 {
        let value = |s| blood.status(s).intensity.max(0.0);
        match self {
            Self::Sedated => value(StatusKind::Sedated).max(value(StatusKind::Sluggish)),
            Self::Unsteady => value(StatusKind::Drunk).max(value(StatusKind::Unsteady)),
            Self::Shiver => value(StatusKind::Chilled),
            Self::Suspicious => value(StatusKind::Paranoid),
            Self::Stimulated => value(StatusKind::Hastened),
            Self::HotFoot => value(StatusKind::Burning),
            Self::TrackingNothing => value(StatusKind::Hallucinating),
            Self::Giddy => value(StatusKind::Euphoric),
            Self::Cough => value(StatusKind::Choking),
        }
    }
    fn tier(self) -> u8 {
        match self {
            Self::Sedated => 3,
            Self::Stimulated | Self::Giddy => 1,
            Self::HotFoot | Self::Cough => 4,
            _ => 2,
        }
    }
    fn clip(self, moving: bool) -> CharacterAnimation {
        use CharacterAnimation::*;
        match (self, moving) {
            (Self::Sedated, false) => Sedated,
            (Self::Sedated, true) => WalkSedated,
            (Self::Unsteady, false) => Unsteady,
            (Self::Unsteady, true) => WalkDrunk,
            (Self::Shiver, false) => Shiver,
            (Self::Shiver, true) => WalkShiver,
            (Self::Suspicious, false) => Suspicious,
            (Self::Suspicious, true) => WalkSuspicious,
            (Self::Stimulated, false) => Stimulated,
            (Self::Stimulated, true) => WalkStimulated,
            (Self::HotFoot, false) => HotFoot,
            (Self::HotFoot, true) => WalkHotFoot,
            (Self::TrackingNothing, false) => TrackingNothing,
            (Self::TrackingNothing, true) => WalkTrackingNothing,
            (Self::Giddy, false) => Giddy,
            (Self::Giddy, true) => WalkGiddy,
            (Self::Cough, false) => Cough,
            (Self::Cough, true) => WalkCough,
        }
    }
}

/// The winner persists through walking, actions, and small intensity fluctuations.
/// Removal and incapacitation still take effect immediately.
#[derive(Default)]
pub(crate) struct ReactionSelection {
    winner: Option<Reaction>,
    held: f32,
    strong: bool,
}

impl ReactionSelection {
    pub fn resolve(
        &mut self,
        blood: &Bloodstream,
        context: AnimationContext,
        dt: f32,
    ) -> CharacterAnimation {
        use CharacterAnimation::*;
        if context.collapsed || blood.incapacitated() || blood.appears_dead() {
            *self = Self::default();
            return Collapsed;
        }
        self.held += dt.max(0.0).min(1.0);
        let mut candidate: Option<Reaction> = None;
        // Explicit order is the tie-break; never depend on hash iteration.
        for reaction in [
            Reaction::Cough,
            Reaction::HotFoot,
            Reaction::Sedated,
            Reaction::Unsteady,
            Reaction::Shiver,
            Reaction::Suspicious,
            Reaction::TrackingNothing,
            Reaction::Giddy,
            Reaction::Stimulated,
        ] {
            if reaction.strength(blood) > 0.0
                && candidate.is_none_or(|old| {
                    reaction.tier() > old.tier()
                        || (reaction.tier() == old.tier()
                            && reaction.strength(blood) > old.strength(blood))
                })
            {
                candidate = Some(reaction);
            }
        }
        let keep = self.winner.is_some_and(|old| {
            old.strength(blood) > 0.0
                && candidate.is_some_and(|new| {
                    old == new
                        || (old.tier() == new.tier()
                            && (self.held < 0.65
                                || new.strength(blood) < old.strength(blood) * 1.25))
                })
        });
        if !keep && self.winner != candidate {
            self.winner = candidate;
            self.held = 0.0;
            self.strong = candidate.is_some_and(|reaction| reaction.strength(blood) >= 1.0);
        }
        if let Some(reaction) = self.winner {
            let intensity = reaction.strength(blood);
            // Separate entry/exit thresholds prevent dose decay from flickering
            // between performances. Both variants have identical loop timing.
            if intensity >= 1.2 {
                self.strong = true;
            } else if intensity < 0.85 {
                self.strong = false;
            }
        }
        match context.posture {
            CharacterPosture::Lying => return Collapsed,
            CharacterPosture::Sitting if !context.moving => return Sitting,
            _ => {}
        }
        if let Some(action) = context.action {
            return action;
        }
        self.winner
            .map(|reaction| reaction.clip(context.moving))
            .unwrap_or(if context.moving { Walk } else { Idle })
    }

    pub fn node(
        &self,
        animation: CharacterAnimation,
        nodes: &CharacterNodes,
    ) -> AnimationNodeIndex {
        let mild = animation.authored_symptom().is_some() && !self.strong;
        nodes[animation as usize + if mild { CharacterAnimation::COUNT } else { 0 }]
    }
}

#[cfg(test)]
pub(crate) fn desired_character_animation(blood: &Bloodstream, moving: bool) -> CharacterAnimation {
    ReactionSelection::default().resolve(
        blood,
        AnimationContext {
            moving,
            ..default()
        },
        0.0,
    )
}

pub(crate) fn character_animation_speed(blood: &Bloodstream, animation: CharacterAnimation) -> f32 {
    use CharacterAnimation::*;
    match animation {
        Stimulated => 1.0 + blood.status(StatusKind::Hastened).intensity.min(3.0) * 0.16,
        Sedated => (0.82
            - blood
                .status(StatusKind::Sedated)
                .intensity
                .max(blood.status(StatusKind::Sluggish).intensity)
                * 0.08)
            .max(0.45),
        Unsteady => {
            0.90 + blood
                .status(StatusKind::Unsteady)
                .intensity
                .max(blood.status(StatusKind::Drunk).intensity)
                .min(3.0)
                * 0.08
        }
        Walk => blood.movement_multiplier().clamp(0.45, 1.65),
        WalkDrunk => blood.movement_multiplier().clamp(0.45, 1.4) * 0.88,
        WalkShiver | WalkSuspicious | WalkHotFoot | WalkTrackingNothing | WalkGiddy | WalkCough
        | WalkStimulated | WalkSedated => blood.movement_multiplier().clamp(0.45, 1.65),
        Shiver | Suspicious | HotFoot | TrackingNothing | Giddy | Cough => {
            let intensity = blood
                .status(animation.authored_symptom().unwrap())
                .intensity;
            (0.88 + intensity * 0.10).clamp(0.9, 1.18)
        }
        _ => 1.0,
    }
}

/// Different actors start at different beats; phase is stable within a session.
pub(crate) fn symptom_start_time(actor: Entity, animation: CharacterAnimation) -> f32 {
    let duration = match animation {
        CharacterAnimation::Shiver
        | CharacterAnimation::WalkShiver
        | CharacterAnimation::HotFoot
        | CharacterAnimation::WalkHotFoot
        | CharacterAnimation::Giddy
        | CharacterAnimation::WalkGiddy
        | CharacterAnimation::Cough
        | CharacterAnimation::WalkCough => 3.6,
        CharacterAnimation::Stimulated | CharacterAnimation::WalkStimulated => 3.6,
        CharacterAnimation::Suspicious
        | CharacterAnimation::WalkSuspicious
        | CharacterAnimation::TrackingNothing
        | CharacterAnimation::WalkTrackingNothing
        | CharacterAnimation::Sedated
        | CharacterAnimation::WalkSedated
        | CharacterAnimation::Unsteady
        | CharacterAnimation::WalkDrunk => 4.8,
        _ => return 0.0,
    };
    (actor.to_bits().wrapping_mul(2654435761) % 997) as f32 / 997.0 * duration
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_owns_one_arm_eases_in_and_lets_go_when_it_must() {
        assert_eq!(mask_group("upper_arm.R"), RIGHT_ARM);
        assert_eq!(mask_group("hand.L"), LEFT_ARM);
        assert_eq!(mask_group("chest"), BODY);
        assert_eq!(mask_group("thigh.R"), BODY, "legs keep walking");

        let (_, nodes) = AnimationGraph::from_clips(
            (0..CharacterAnimation::COUNT * 2).map(|_| Handle::<AnimationClip>::default()),
        );
        let nodes: CharacterNodes = nodes.try_into().unwrap();
        let mut player = AnimationPlayer::default();
        let weight = |player: &AnimationPlayer, clip: CharacterAnimation| {
            player.animation(nodes[clip as usize]).unwrap().weight()
        };

        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            None,
            CharacterAnimation::Walk,
            0.1,
        );
        let eased = weight(&player, CharacterAnimation::HoldR);
        assert!(eased > 0.0 && eased < HOLD_WEIGHT, "eases in: {eased}");
        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            None,
            CharacterAnimation::Walk,
            1.0,
        );
        assert_eq!(weight(&player, CharacterAnimation::HoldR), HOLD_WEIGHT);

        // Only the punching arm lets go; the other keeps its grip.
        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            None,
            CharacterAnimation::Punch,
            1.0,
        );
        assert_eq!(weight(&player, CharacterAnimation::HoldR), 0.0);
        assert_eq!(weight(&player, CharacterAnimation::HoldL), HOLD_WEIGHT);
        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            None,
            CharacterAnimation::PunchL,
            1.0,
        );
        assert_eq!(weight(&player, CharacterAnimation::HoldR), HOLD_WEIGHT);
        assert_eq!(weight(&player, CharacterAnimation::HoldL), 0.0);

        // Agitating in the hands: the batch's hand swirls, the other holds.
        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            Some(1),
            CharacterAnimation::Idle,
            1.0,
        );
        assert_eq!(weight(&player, CharacterAnimation::HoldL), 0.0);
        assert_eq!(weight(&player, CharacterAnimation::SwirlL), HOLD_WEIGHT);
        assert_eq!(weight(&player, CharacterAnimation::HoldR), HOLD_WEIGHT);
        assert_eq!(weight(&player, CharacterAnimation::SwirlR), 0.0);

        drive_holds(
            &mut player,
            &nodes,
            false,
            [true, true],
            None,
            CharacterAnimation::Collapsed,
            1.0,
        );
        assert_eq!(
            weight(&player, CharacterAnimation::HoldL),
            0.0,
            "nobody holds a pose on the floor"
        );
    }

    fn blood(status: StatusKind, intensity: f32) -> Bloodstream {
        let mut blood = Bloodstream::default();
        blood.add_status(status, 30.0, intensity);
        blood
    }

    #[test]
    fn all_nine_symptoms_survive_locomotion_and_clear_to_neutral() {
        for (status, idle, walk) in [
            (
                StatusKind::Hastened,
                CharacterAnimation::Stimulated,
                CharacterAnimation::WalkStimulated,
            ),
            (
                StatusKind::Sedated,
                CharacterAnimation::Sedated,
                CharacterAnimation::WalkSedated,
            ),
            (
                StatusKind::Drunk,
                CharacterAnimation::Unsteady,
                CharacterAnimation::WalkDrunk,
            ),
            (
                StatusKind::Chilled,
                CharacterAnimation::Shiver,
                CharacterAnimation::WalkShiver,
            ),
            (
                StatusKind::Paranoid,
                CharacterAnimation::Suspicious,
                CharacterAnimation::WalkSuspicious,
            ),
            (
                StatusKind::Burning,
                CharacterAnimation::HotFoot,
                CharacterAnimation::WalkHotFoot,
            ),
            (
                StatusKind::Hallucinating,
                CharacterAnimation::TrackingNothing,
                CharacterAnimation::WalkTrackingNothing,
            ),
            (
                StatusKind::Euphoric,
                CharacterAnimation::Giddy,
                CharacterAnimation::WalkGiddy,
            ),
            (
                StatusKind::Choking,
                CharacterAnimation::Cough,
                CharacterAnimation::WalkCough,
            ),
        ] {
            let mut blood = blood(status, 1.0);
            let mut state = ReactionSelection::default();
            assert_eq!(state.resolve(&blood, default(), 0.0), idle);
            assert_eq!(
                state.resolve(
                    &blood,
                    AnimationContext {
                        moving: true,
                        ..default()
                    },
                    0.1
                ),
                walk
            );
            blood.counter_status(status, 100.0, 100.0);
            assert_eq!(
                state.resolve(
                    &blood,
                    AnimationContext {
                        moving: true,
                        ..default()
                    },
                    0.01
                ),
                CharacterAnimation::Walk
            );
            assert_eq!(
                state.resolve(&blood, default(), 0.01),
                CharacterAnimation::Idle
            );
        }
    }

    #[test]
    fn expression_strength_has_hysteresis_and_preserves_action_priority() {
        let (_, nodes) = AnimationGraph::from_clips(
            (0..CharacterAnimation::COUNT * 2).map(|_| Handle::<AnimationClip>::default()),
        );
        let nodes: CharacterNodes = nodes.try_into().unwrap();
        for status in [
            StatusKind::Chilled,
            StatusKind::Paranoid,
            StatusKind::Burning,
            StatusKind::Hallucinating,
            StatusKind::Euphoric,
            StatusKind::Choking,
            StatusKind::Hastened,
            StatusKind::Sedated,
            StatusKind::Sluggish,
            StatusKind::Drunk,
            StatusKind::Unsteady,
        ] {
            let mut state = ReactionSelection::default();
            let clip = state.resolve(&blood(status, 0.6), default(), 0.1);
            let mild = nodes[clip as usize + CharacterAnimation::COUNT];
            let strong = nodes[clip as usize];
            assert_eq!(state.node(clip, &nodes), mild);
            state.resolve(&blood(status, 1.1), default(), 0.1);
            assert_eq!(state.node(clip, &nodes), mild);
            state.resolve(&blood(status, 1.8), default(), 0.1);
            assert_eq!(state.node(clip, &nodes), strong);
            state.resolve(&blood(status, 0.9), default(), 0.1);
            assert_eq!(state.node(clip, &nodes), strong);
            state.resolve(&blood(status, 0.6), default(), 0.1);
            assert_eq!(state.node(clip, &nodes), mild);
            let action = state.resolve(
                &blood(status, 0.6),
                AnimationContext {
                    action: Some(CharacterAnimation::Pour),
                    ..default()
                },
                0.1,
            );
            assert_eq!(action, CharacterAnimation::Pour);
            assert_eq!(state.node(action, &nodes), nodes[action as usize]);
            state.resolve(&Bloodstream::default(), default(), 0.1);
            state.resolve(&blood(status, 1.05), default(), 0.1);
            assert_eq!(
                state.node(clip, &nodes),
                strong,
                "new effect resets strength latch"
            );
        }
    }

    #[test]
    fn paranoia_is_distinct_from_haste_and_euphoria() {
        let mut blood = blood(StatusKind::Hastened, 2.0);
        blood.add_status(StatusKind::Euphoric, 30.0, 2.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Giddy
        );
        blood.add_status(StatusKind::Paranoid, 30.0, 0.6);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Suspicious
        );
        assert_eq!(
            desired_character_animation(&blood, true),
            CharacterAnimation::WalkSuspicious
        );
    }

    #[test]
    fn a_challenger_needs_both_a_margin_and_a_minimum_hold() {
        let mut state = ReactionSelection::default();
        let mut blood = blood(StatusKind::Chilled, 1.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.0),
            CharacterAnimation::Shiver
        );
        blood.add_status(StatusKind::Paranoid, 30.0, 1.15);
        assert_eq!(
            state.resolve(&blood, default(), 1.0),
            CharacterAnimation::Shiver
        );
        blood.add_status(StatusKind::Paranoid, 30.0, 1.8);
        assert_eq!(
            state.resolve(&blood, default(), 0.01),
            CharacterAnimation::Suspicious
        );
        blood.add_status(StatusKind::Chilled, 30.0, 3.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.1),
            CharacterAnimation::Suspicious
        );
        assert_eq!(
            state.resolve(&blood, default(), 0.6),
            CharacterAnimation::Shiver
        );
        blood.counter_status(StatusKind::Chilled, 100.0, 100.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.01),
            CharacterAnimation::Suspicious
        );
    }

    #[test]
    fn distress_preempts_mood_without_waiting_but_collapse_still_wins() {
        let mut state = ReactionSelection::default();
        let mut blood = blood(StatusKind::Euphoric, 2.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.0),
            CharacterAnimation::Giddy
        );
        blood.add_status(StatusKind::Hallucinating, 30.0, 1.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.01),
            CharacterAnimation::TrackingNothing
        );
        blood.add_status(StatusKind::Burning, 30.0, 1.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.01),
            CharacterAnimation::HotFoot
        );
        blood.add_status(StatusKind::Choking, 30.0, 2.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.7),
            CharacterAnimation::Cough
        );
        blood.add_status(StatusKind::Sedated, 30.0, 2.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.01),
            CharacterAnimation::Collapsed
        );
    }

    #[test]
    fn respiratory_distress_wins_an_equal_mix_and_suppresses_its_jitter() {
        let mut blood = blood(StatusKind::Burning, 1.0);
        blood.add_status(StatusKind::Choking, 30.0, 1.0);
        assert_eq!(
            desired_character_animation(&blood, false),
            CharacterAnimation::Cough
        );
        for (kind, clip) in [
            (StatusKind::Burning, CharacterAnimation::HotFoot),
            (
                StatusKind::Hallucinating,
                CharacterAnimation::TrackingNothing,
            ),
            (StatusKind::Euphoric, CharacterAnimation::Giddy),
            (StatusKind::Choking, CharacterAnimation::Cough),
        ] {
            assert_eq!(clip.authored_symptom(), Some(kind));
        }
    }

    #[test]
    fn collapse_posture_and_actions_have_explicit_precedence() {
        let mut state = ReactionSelection::default();
        let mut blood = blood(StatusKind::Chilled, 1.0);
        assert_eq!(
            state.resolve(
                &blood,
                AnimationContext {
                    action: Some(CharacterAnimation::Pour),
                    ..default()
                },
                0.0
            ),
            CharacterAnimation::Pour
        );
        assert_eq!(
            state.resolve(&blood, default(), 0.0),
            CharacterAnimation::Shiver
        );
        for (posture, expected) in [
            (CharacterPosture::Lying, CharacterAnimation::Collapsed),
            (CharacterPosture::Sitting, CharacterAnimation::Sitting),
        ] {
            assert_eq!(
                state.resolve(
                    &blood,
                    AnimationContext {
                        posture,
                        action: Some(CharacterAnimation::Pour),
                        ..default()
                    },
                    0.0
                ),
                expected
            );
        }
        assert_eq!(
            state.resolve(
                &blood,
                AnimationContext {
                    moving: true,
                    collapsed: true,
                    action: Some(CharacterAnimation::Apply),
                    ..default()
                },
                0.0
            ),
            CharacterAnimation::Collapsed
        );
        blood.add_status(StatusKind::Sedated, 30.0, 2.0);
        assert_eq!(
            state.resolve(
                &blood,
                AnimationContext {
                    moving: true,
                    action: Some(CharacterAnimation::Pour),
                    ..default()
                },
                0.0
            ),
            CharacterAnimation::Collapsed
        );
        blood.counter_status(StatusKind::Sedated, 100.0, 100.0);
        assert_eq!(
            state.resolve(&blood, default(), 0.0),
            CharacterAnimation::Shiver
        );
    }

    #[test]
    fn duration_does_not_accelerate_a_pose_and_intensity_is_capped() {
        let mut blood = blood(StatusKind::Chilled, 0.6);
        let initial = character_animation_speed(&blood, CharacterAnimation::Shiver);
        blood.add_status(StatusKind::Chilled, 120.0, 0.6);
        assert_eq!(
            character_animation_speed(&blood, CharacterAnimation::Shiver),
            initial
        );
        blood.add_status(StatusKind::Chilled, 120.0, 30.0);
        assert_eq!(
            character_animation_speed(&blood, CharacterAnimation::Shiver),
            1.18
        );
        assert!(character_animation_speed(&blood, CharacterAnimation::WalkShiver) >= 0.45);
    }

    fn empty_gltf() -> Gltf {
        Gltf {
            scenes: default(),
            named_scenes: default(),
            meshes: default(),
            named_meshes: default(),
            materials: default(),
            named_materials: default(),
            nodes: default(),
            named_nodes: default(),
            skins: default(),
            named_skins: default(),
            default_scene: None,
            animations: default(),
            named_animations: default(),
            source: None,
        }
    }

    #[test]
    fn names_ignore_export_order_and_missing_walk_effect_keeps_walking() {
        let mut assets = Assets::<AnimationClip>::default();
        let idle = assets.add(AnimationClip::default());
        let walk = assets.add(AnimationClip::default());
        let shiver = assets.add(AnimationClip::default());
        let mut base = empty_gltf();
        base.named_animations.insert("Walk".into(), walk.clone());
        base.named_animations.insert("Idle".into(), idle.clone());
        let mut effects = empty_gltf();
        effects.animations = vec![shiver.clone(), idle.clone()];
        effects
            .named_animations
            .insert("Shiver".into(), shiver.clone());
        let sources = [Some(&base), None, Some(&effects)];
        assert_eq!(
            named_clip(CharacterAnimation::Shiver, &sources),
            (shiver, false)
        );
        assert_eq!(
            named_clip(CharacterAnimation::WalkShiver, &sources),
            (walk, true)
        );
        assert_eq!(
            named_clip(CharacterAnimation::Suspicious, &sources),
            (idle, true)
        );
    }

    fn paths(gltf: &bevy::gltf::gltf::Gltf) -> std::collections::HashMap<usize, String> {
        fn visit(
            node: gltf::Node,
            prefix: &str,
            out: &mut std::collections::HashMap<usize, String>,
        ) {
            let path = format!("{prefix}/{}", node.name().unwrap_or(""));
            out.insert(node.index(), path.clone());
            for child in node.children() {
                visit(child, &path, out);
            }
        }
        let mut result = std::collections::HashMap::new();
        for root in gltf.scenes().next().unwrap().nodes() {
            visit(root, "", &mut result);
        }
        result
    }

    #[test]
    fn exported_library_matches_manifest_and_all_character_skeletons() {
        use bevy::gltf::gltf::Gltf as Document;
        let effects =
            Document::from_slice(include_bytes!("../assets/3dassets/glb/chem_effects.glb"))
                .unwrap();
        let actions =
            Document::from_slice(include_bytes!("../assets/3dassets/glb/chem_actions.glb"))
                .unwrap();
        let effect_paths = paths(&effects);
        for entry in
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/3dassets/glb")).unwrap()
        {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if !name.starts_with("first_char_") || !name.ends_with(".glb") {
                continue;
            }
            let base = Document::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let sources = [&base, &actions, &effects];
            for (index, animation) in CharacterAnimation::ALL.into_iter().enumerate() {
                assert_eq!(index, animation as usize);
                assert!(
                    sources[animation.source()]
                        .animations()
                        .any(|a| a.name() == Some(animation.name())),
                    "{name}: {}",
                    animation.name()
                );
                if animation.authored_symptom().is_some() {
                    let mild = format!("{}Mild", animation.name());
                    assert!(
                        effects
                            .animations()
                            .any(|a| a.name() == Some(mild.as_str())),
                        "missing {mild}"
                    );
                }
            }
            let target_paths = paths(&base);
            for animation in effects.animations() {
                for channel in animation.channels() {
                    let target = &effect_paths[&channel.target().node().index()];
                    assert!(
                        target_paths.values().any(|path| path == target),
                        "{name}: {} target {target}",
                        animation.name().unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn effect_clips_loop_without_root_motion_or_nonfinite_keys() {
        use gltf::{animation::util::ReadOutputs, Gltf as Document};
        let gltf = Document::from_slice(include_bytes!("../assets/3dassets/glb/chem_effects.glb"))
            .unwrap();
        for animation in gltf.animations() {
            let name = animation.name().unwrap();
            let mut animated_channels = 0;
            for channel in animation.channels() {
                let reader = channel.reader(|_| gltf.blob.as_deref());
                let times: Vec<_> = reader.read_inputs().unwrap().collect();
                let expected = if [
                    "Suspicious",
                    "TrackingNothing",
                    "Sedated",
                    "Unsteady",
                    "WalkDrunk",
                ]
                .iter()
                .any(|family| name.contains(family))
                {
                    4.8
                } else {
                    3.6
                };
                assert!(
                    (times.last().unwrap() - expected).abs() < 0.04,
                    "{name} duration"
                );
                let keys: Vec<Vec<f32>> = match reader.read_outputs().unwrap() {
                    ReadOutputs::Translations(values) | ReadOutputs::Scales(values) => {
                        values.map(|v| v.to_vec()).collect()
                    }
                    ReadOutputs::Rotations(values) => {
                        values.into_f32().map(|v| v.to_vec()).collect()
                    }
                    _ => panic!("unexpected morph track"),
                };
                assert!(keys.iter().flatten().all(|v| v.is_finite()));
                let first = &keys[0];
                let last = keys.last().unwrap();
                assert!(
                    first.iter().zip(last).all(|(a, b)| (a - b).abs() < 0.001),
                    "{name} loop seam on {:?}",
                    channel.target().node().name()
                );
                if keys
                    .iter()
                    .any(|key| key.iter().zip(first).any(|(a, b)| (a - b).abs() > 0.001))
                {
                    animated_channels += 1;
                }
                if channel.target().node().name() == Some("root") {
                    assert!(
                        keys.iter()
                            .all(|key| key.iter().zip(first).all(|(a, b)| (a - b).abs() < 0.001)),
                        "{name} must stay in place"
                    );
                }
            }
            assert!(
                animated_channels > 2,
                "{name} accidentally exported a static pose"
            );
        }
    }
}
