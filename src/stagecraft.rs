//! Shared, event-driven presentation for real chemistry actions and threats.
//! Cues are emitted only after authority validation. All motion targets visual
//! children; hit testing, navigation, damage and replication roots are unchanged.
use crate::{
    audio::{Sfx, WorldSfx},
    character_animation::CharacterAnimation,
    containers::{Container, ContainerVisual},
    AppState,
};
use bevy::{ecs::entity::MapEntities, prelude::*};
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PresentActions;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ActionKind {
    Apply,
    Charge,
    CultAttack,
    CultNotice,
    Pour,
    Stagger,
    // Appended: the enum crosses the wire by position.
    Punch,
    Splash,
    Inject,
    PunchL,
    SplashL,
    InjectL,
    Spray,
    SprayL,
    Swing,
    SwingL,
}
impl ActionKind {
    /// The one-handed gestures, made with the hand that acted: the hand you
    /// have selected, which is also the hand holding what you act with.
    pub(crate) fn with_hand(self, hand: crate::containers::Hand) -> Self {
        match (self, hand) {
            (Self::Punch, crate::containers::Hand::Left) => Self::PunchL,
            (Self::Splash, crate::containers::Hand::Left) => Self::SplashL,
            (Self::Inject, crate::containers::Hand::Left) => Self::InjectL,
            (Self::Spray, crate::containers::Hand::Left) => Self::SprayL,
            (Self::Swing, crate::containers::Hand::Left) => Self::SwingL,
            (kind, _) => kind,
        }
    }
    fn animation(self) -> CharacterAnimation {
        match self {
            Self::Apply => CharacterAnimation::Apply,
            Self::Charge => CharacterAnimation::Charge,
            Self::CultAttack => CharacterAnimation::CultAttack,
            Self::CultNotice => CharacterAnimation::CultNotice,
            Self::Pour => CharacterAnimation::Pour,
            Self::Stagger => CharacterAnimation::Stagger,
            Self::Punch => CharacterAnimation::Punch,
            Self::Splash => CharacterAnimation::Splash,
            Self::Inject => CharacterAnimation::Inject,
            Self::PunchL => CharacterAnimation::PunchL,
            Self::SplashL => CharacterAnimation::SplashL,
            Self::InjectL => CharacterAnimation::InjectL,
            Self::Spray => CharacterAnimation::Spray,
            Self::SprayL => CharacterAnimation::SprayL,
            Self::Swing => CharacterAnimation::Swing,
            Self::SwingL => CharacterAnimation::SwingL,
        }
    }
    /// The same gesture as seen from behind your own eyes, for the ones the
    /// viewmodel has a take of. The rest keep its hold and move the item.
    pub(crate) fn first_person(self) -> Option<CharacterAnimation> {
        match self {
            Self::Punch => Some(CharacterAnimation::FpPunch),
            Self::Splash => Some(CharacterAnimation::FpSplash),
            Self::Inject => Some(CharacterAnimation::FpInject),
            Self::PunchL => Some(CharacterAnimation::FpPunchL),
            Self::SplashL => Some(CharacterAnimation::FpSplashL),
            Self::InjectL => Some(CharacterAnimation::FpInjectL),
            Self::Spray => Some(CharacterAnimation::FpSpray),
            Self::SprayL => Some(CharacterAnimation::FpSprayL),
            Self::Swing => Some(CharacterAnimation::FpSwing),
            Self::SwingL => Some(CharacterAnimation::FpSwingL),
            _ => None,
        }
    }
    fn duration(self) -> f32 {
        match self {
            Self::Apply => 0.9,
            Self::Charge => 1.0,
            Self::CultAttack => 0.8,
            Self::CultNotice => 1.0,
            Self::Pour => 1.05,
            Self::Stagger => 1.2,
            // Matching `build_chemistry_actions.py`.
            Self::Punch | Self::PunchL => 0.5,
            Self::Splash | Self::SplashL => 0.7,
            Self::Inject | Self::InjectL => 0.6,
            Self::Spray | Self::SprayL => 0.45,
            Self::Swing | Self::SwingL => 0.7,
        }
    }
}
#[derive(Message, Clone, Debug, Serialize, Deserialize, MapEntities)]
pub(crate) struct ActionCue {
    #[entities]
    pub actor: Entity,
    #[entities]
    pub item: Option<Entity>,
    pub kind: ActionKind,
    pub target: Vec3,
}
#[derive(Message, Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BlastCue {
    pub position: Vec3,
    pub power: f32,
}
#[derive(Component)]
pub(crate) struct Performance {
    kind: ActionKind,
    remaining: f32,
}
impl Performance {
    pub(crate) fn animation(&self, blood: &chem_sim::Bloodstream) -> Option<CharacterAnimation> {
        (!blood.incapacitated() && !blood.appears_dead() && self.remaining > 0.0)
            .then(|| self.kind.animation())
    }

    /// The first-person viewmodel's take of this, if it has one.
    pub(crate) fn first_person(&self, blood: &chem_sim::Bloodstream) -> Option<CharacterAnimation> {
        self.animation(blood).and(self.kind.first_person())
    }

    /// A gesture only this peer sees, with no cue sent: a hallucinating
    /// chemist swatting at a phantom (`fx::hallucination`). A real action
    /// inserted over it simply replaces it.
    pub(crate) fn local(kind: ActionKind) -> Self {
        Self {
            kind,
            remaining: kind.duration(),
        }
    }

    /// A clip already playing, for tests that need to assert nothing queues a
    /// second one on top of it.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            kind: ActionKind::Apply,
            remaining: ActionKind::Apply.duration(),
        }
    }
}
#[derive(Component)]
struct ItemGesture {
    kind: ActionKind,
    elapsed: f32,
    target: Vec3,
}

#[derive(Component)]
struct SprayTrigger;

pub(crate) fn dress_spray_trigger(
    commands: &mut Commands,
    visual: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) {
    let pivot = commands
        .spawn((
            SprayTrigger,
            Transform::from_xyz(0.0, 0.047, -0.020),
            Visibility::Inherited,
            ChildOf(visual),
        ))
        .id();
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.012, 0.033, 0.009))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.035, 0.05, 0.065),
            ..default()
        })),
        Transform::from_xyz(0.0, -0.016, 0.0),
        ChildOf(pivot),
    ));
}

fn animate_spray_triggers(
    gestures: Query<&ItemGesture>,
    mut triggers: Query<(&ChildOf, &mut Transform), With<SprayTrigger>>,
) {
    for (parent, mut transform) in &mut triggers {
        let squeeze = gestures
            .get(parent.parent())
            .ok()
            .filter(|g| matches!(g.kind, ActionKind::Spray | ActionKind::SprayL))
            .map_or(0.0, |g| {
                (g.elapsed / g.kind.duration() * std::f32::consts::PI)
                    .sin()
                    .max(0.0)
            });
        transform.rotation = Quat::from_rotation_x(-0.45 * squeeze);
    }
}

#[derive(Component)]
struct EffectPart {
    elapsed: f32,
    life: f32,
    start: f32,
    end: f32,
    drift: Vec3,
    alpha: f32,
}
#[derive(Resource)]
struct EffectAssets {
    sphere: Handle<Mesh>,
    stream: Handle<Mesh>,
}
#[derive(Component)]
struct ChargeLamp(Entity);

pub struct StagecraftPlugin;
impl Plugin for StagecraftPlugin {
    fn build(&self, app: &mut App) {
        app.add_mapped_server_message::<ActionCue>(Channel::Ordered)
            .add_server_message::<BlastCue>(Channel::Ordered)
            .add_systems(Startup, load_assets)
            .add_systems(
                Update,
                (receive_actions, notice_stagger, expire_performances)
                    .chain()
                    .in_set(PresentActions)
                    .run_if(in_state(AppState::Playing)),
            )
            .add_systems(
                Update,
                (
                    machine_cues,
                    tag_hand_anchors,
                    dress_charge_lamps,
                    animate_charge_lamps,
                    animate_items,
                    animate_spray_triggers.after(animate_items),
                    fizz_agitated_batches,
                    animate_effects,
                    animate_rituals,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}
/// Deferred writes keep action handlers below Bevy's system parameter limit,
/// and keep small headless gameplay tests independent of presentation plugins.
pub(crate) fn action(commands: &mut Commands, cue: ActionCue) {
    commands.queue(move |world: &mut World| {
        if let Some(mut local) = world.get_resource_mut::<Messages<ActionCue>>() {
            local.write(cue.clone());
        }
        if let Some(mut network) = world.get_resource_mut::<Messages<ToClients<ActionCue>>>() {
            network.write(ToClients {
                targets: SendTargets::CLIENTS_ONLY,
                message: cue,
            });
        }
    });
}
pub(crate) fn blast(commands: &mut Commands, position: Vec3, power: f32) {
    commands.queue(move |world: &mut World| {
        let cue = BlastCue { position, power };
        if let Some(mut local) = world.get_resource_mut::<Messages<BlastCue>>() {
            local.write(cue.clone());
        }
        if let Some(mut network) = world.get_resource_mut::<Messages<ToClients<BlastCue>>>() {
            network.write(ToClients {
                targets: SendTargets::CLIENTS_ONLY,
                message: cue,
            });
        }
    });
}
fn load_assets(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(EffectAssets {
        sphere: meshes.add(Sphere::new(1.0).mesh().ico(1).unwrap()),
        stream: meshes.add(Cylinder::new(1.0, 1.0)),
    });
}
fn receive_actions(
    mut commands: Commands,
    mut cues: MessageReader<ActionCue>,
    visuals: Query<(Entity, &ContainerVisual)>,
) {
    for cue in cues.read() {
        if !cue.target.is_finite() {
            continue;
        }
        if let Ok(mut actor) = commands.get_entity(cue.actor) {
            actor.insert(Performance {
                kind: cue.kind,
                remaining: cue.kind.duration(),
            });
        }
        if let Some(item) = cue.item {
            for (entity, visual) in &visuals {
                if visual.0 == item {
                    commands.entity(entity).insert(ItemGesture {
                        kind: cue.kind,
                        elapsed: 0.0,
                        target: cue.target,
                    });
                }
            }
        }
    }
}
fn expire_performances(
    mut commands: Commands,
    time: Res<Time>,
    mut performances: Query<(Entity, &mut Performance)>,
) {
    for (e, mut p) in &mut performances {
        p.remaining -= time.delta_secs();
        if p.remaining <= 0.0 {
            commands.entity(e).remove::<Performance>();
        }
    }
}
/// How far along the hand, from the wrist, the middle of the palm is.
const PALM_ALONG: f32 = 0.07;
/// Air between an item's side and the palm, so it rests against the hand
/// rather than inside it.
const PALM_GAP: f32 = 0.012;
/// For a held thing with no `Container` to say how wide it is.
const HELD_ITEM_RADIUS: f32 = 0.04;
/// A weapon's handle sits in the fist, not beside it.
const WEAPON_GRIP_RADIUS: f32 = 0.015;

/// Where a held item's centre sits in its hand joint's space: against the
/// middle of the palm, pushed out by its own radius. The palm faces the hand
/// joint's -X on the right and +X on the left (measured on the rig: with the
/// arms hanging, those face the thighs). The hold clips turn that palm in
/// toward the item with the fingers forward around it.
fn palm_seat(hand: crate::containers::Hand, radius: f32) -> Vec3 {
    let inward = match hand {
        crate::containers::Hand::Right => -1.0,
        crate::containers::Hand::Left => 1.0,
    };
    Vec3::new(inward * (radius + PALM_GAP), PALM_ALONG, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn animate_items(
    mut commands: Commands,
    time: Res<Time>,
    mut visuals: Query<(
        Entity,
        &ContainerVisual,
        &mut Transform,
        Option<&mut ItemGesture>,
    )>,
    slots: Query<&crate::containers::InSlot>,
    mixing: Query<(), With<crate::machines::AgitationRun>>,
    held: Query<(
        &crate::containers::HeldBy,
        Option<&crate::containers::InventorySlot>,
        &GlobalTransform,
    )>,
    hands: Query<(&HandAnchor, &GlobalTransform)>,
    local: Query<Entity, With<crate::player::LocalPlayer>>,
    capture: Option<Res<crate::capture::CaptureState>>,
    weapons: Query<&crate::combat::MeleeWeapon>,
    viewmodel_hands: Query<(&crate::player::viewmodel::ViewmodelHand, &GlobalTransform)>,
    sizes: Query<&Container>,
) {
    for (e, visual, mut t, gesture) in &mut visuals {
        *t = Transform::default();
        let mut anchored = false;
        if let Ok((holder, slot, root)) = held.get(visual.0) {
            let first_person = local.single().ok() == Some(holder.0)
                && !capture.as_ref().is_some_and(|s| s.free_camera);
            // Anchor to the hand this item is actually in. An item with
            // `HeldBy` but no slot yet is mid-pickup; the right hand is the
            // better guess than no hand at all.
            let wanted = slot
                .and_then(|slot| slot.slot.hand())
                .unwrap_or(crate::containers::Hand::Right);
            // Your own item goes in your viewmodel's hand; until that has
            // loaded it stays where `carry_held_containers` hung it.
            // A first-person hand also says how far its arms are drawn in.
            let hand = if first_person {
                viewmodel_hands
                    .iter()
                    .find(|(hand, _)| hand.0 == wanted)
                    .map(|(hand, at)| (at, hand.1))
            } else {
                hands
                    .iter()
                    .find(|(anchor, _)| anchor.actor == holder.0 && anchor.hand == wanted)
                    .map(|(_, at)| (at, 1.0))
            };
            if let Some((hand, squeeze)) = hand {
                let weapon = weapons.get(visual.0).ok();
                let radius = if weapon.is_some() {
                    WEAPON_GRIP_RADIUS
                } else {
                    sizes
                        .get(visual.0)
                        .map_or(HELD_ITEM_RADIUS, |item| item.kind.dimensions().0)
                };
                // The squeeze narrows the hand's own sideways axis too; undo
                // it, or the item sinks into the fingers.
                let seat = palm_seat(wanted, radius);
                let seat = Vec3::new(seat.x / squeeze.max(0.1), seat.y, seat.z);
                let point = hand.transform_point(seat);
                t.translation = root.affine().inverse().transform_point3(point);
                // A beaker stays upright whatever the wrist does; a weapon is
                // gripped, so it turns with the hand. The hand joint's +Z is
                // the model's forward with the arm hanging, which is where a
                // held weapon's length points.
                if let Some(weapon) = weapon {
                    // Relative to the item's root, not from the hand alone:
                    // in first person both share the FOV stretch, which skews
                    // the hand's own global rotation but cancels out here.
                    let (_, grip, _) =
                        (root.affine().inverse() * hand.affine()).to_scale_rotation_translation();
                    t.rotation = grip;
                    t.translation += grip * Vec3::Z * weapon.0.reach_past_grip();
                }
                anchored = true;
            }
        }
        if let Some(mut g) = gesture {
            g.elapsed += time.delta_secs();
            let phase = (g.elapsed / g.kind.duration()).clamp(0.0, 1.0);
            let weight = (phase * std::f32::consts::PI).sin();
            match g.kind {
                ActionKind::Apply | ActionKind::Inject | ActionKind::InjectL => {
                    if !anchored {
                        t.translation += Vec3::new(-0.10, 0.045, -0.16) * weight;
                    }
                    t.rotation = Quat::from_rotation_x(1.57 * weight);
                }
                ActionKind::Pour | ActionKind::Splash | ActionKind::SplashL => {
                    if !anchored {
                        t.translation += Vec3::new(-0.07, 0.04, -0.08) * weight;
                    }
                    t.rotation = Quat::from_rotation_z(0.9 * weight);
                }
                ActionKind::Spray | ActionKind::SprayL => {
                    t.translation += Vec3::new(0.0, 0.008, 0.018) * weight;
                    if let Ok((_, _, root)) = held.get(visual.0) {
                        let from = root.transform_point(t.translation);
                        let aim = root
                            .affine()
                            .inverse()
                            .transform_vector3(g.target - from)
                            .normalize_or_zero();
                        if aim != Vec3::ZERO {
                            t.rotation = Quat::from_rotation_arc(Vec3::NEG_Z, aim);
                        }
                    }
                    t.rotation *= Quat::from_rotation_x(-0.10 * weight);
                }
                ActionKind::Charge => {
                    t.translation.y = -0.045 * weight;
                    t.rotation = Quat::from_rotation_x(-0.25 * weight);
                }
                _ => {}
            }
            if phase >= 1.0 {
                commands.entity(e).remove::<ItemGesture>();
            }
        } else if slots
            .get(visual.0)
            .is_ok_and(|slot| mixing.contains(slot.0))
        {
            t.rotation = Quat::from_rotation_z((time.elapsed_secs() * 17.0).sin() * 0.035);
        }
    }
}
fn part(
    commands: &mut Commands,
    assets: &EffectAssets,
    materials: &mut Assets<StandardMaterial>,
    position: Vec3,
    color: Color,
    life: f32,
    start: f32,
    end: f32,
    drift: Vec3,
    alpha: f32,
) -> Entity {
    commands
        .spawn((
            crate::fx::FxOnly,
            Mesh3d(assets.sphere.clone()),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: color.with_alpha(alpha),
                alpha_mode: AlphaMode::Blend,
                perceptual_roughness: 1.0,
                unlit: true,
                ..default()
            })),
            Transform::from_translation(position).with_scale(Vec3::splat(start)),
            EffectPart {
                elapsed: 0.0,
                life,
                start,
                end,
                drift,
                alpha,
            },
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

/// A bubble every this many seconds from each batch being agitated.
const FIZZ_EVERY: f32 = 0.12;

/// A batch being agitated fizzes: bubbles in its own colour rise through it
/// and off the surface for as long as the run lasts, in a Mixing Chamber or in
/// your hands. They ride on the glass, so a swirled or carried beaker keeps
/// its own, and the colour they carry shifts as the batch turns.
#[allow(clippy::too_many_arguments)]
fn fizz_agitated_batches(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    assets: Res<EffectAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    runs: Query<&crate::machines::AgitationRun>,
    batches: Query<&Container>,
    visuals: Query<(Entity, &ContainerVisual)>,
    parts: Query<(), With<EffectPart>>,
    mut clock: Local<(f32, u32)>,
) {
    let Some(db) = db else {
        return;
    };
    clock.0 += time.delta_secs();
    if clock.0 < FIZZ_EVERY {
        return;
    }
    clock.0 %= FIZZ_EVERY;
    if parts.iter().count() > 150 {
        return;
    }
    for run in &runs {
        let Ok(batch) = batches.get(run.destination) else {
            continue;
        };
        let volume = batch.solution.total_volume();
        let Some((glass, _)) = visuals
            .iter()
            .find(|(_, visual)| visual.0 == run.destination)
        else {
            continue;
        };
        if !volume.is_positive() {
            continue;
        }
        // Scattered over the surface by the golden angle, never twice alike.
        clock.1 = clock.1.wrapping_add(1);
        let n = clock.1 as f32;
        let (radius, height, centre) = crate::containers::liquid_geometry(batch.kind);
        let fill = (volume.as_f32() / batch.kind.capacity().as_f32()).clamp(0.02, 1.0);
        let surface = centre - height * 0.5 + fill * height;
        let spread = radius * 0.7 * (n * 0.618).fract().sqrt();
        let angle = n * 2.399;
        let from = Vec3::new(angle.cos() * spread, surface - 0.02, angle.sin() * spread);
        let [r, g, b] = batch.solution.color(&db.reagents);
        let bubble = part(
            &mut commands,
            &assets,
            &mut materials,
            from,
            Color::srgb(r, g, b).mix(&Color::WHITE, 0.45),
            0.55,
            0.004,
            0.009,
            Vec3::Y * 0.09,
            0.7,
        );
        commands.entity(bubble).insert(ChildOf(glass));
    }
}
fn machine_cues(
    mut commands: Commands,
    mut cues: MessageReader<WorldSfx>,
    assets: Res<EffectAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    machines: Query<(&Transform, &crate::machines::ContainerSlot), With<crate::machines::Machine>>,
    parts: Query<(), With<EffectPart>>,
) {
    if parts.iter().count() > 150 {
        cues.clear();
        return;
    }
    for cue in cues.read() {
        if !matches!(
            cue.sound,
            Sfx::DispensePour | Sfx::BufferTransfer | Sfx::ReactionOccurred | Sfx::PackagePop
        ) {
            continue;
        }
        let target = machines.iter().min_by(|(a, _), (b, _)| {
            a.translation
                .distance_squared(cue.position)
                .total_cmp(&b.translation.distance_squared(cue.position))
        });
        let Some((machine, slot)) = target else {
            continue;
        };
        if machine.translation.distance(cue.position) > 2.0 {
            continue;
        }
        let position = machine.translation + slot.offset;
        if cue.sound == Sfx::DispensePour {
            commands.spawn((
                Mesh3d(assets.stream.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgba(0.48, 0.80, 0.82, 0.8),
                    alpha_mode: AlphaMode::Blend,
                    ..default()
                })),
                Transform::from_translation(position + Vec3::Y * 0.09)
                    .with_scale(Vec3::new(0.003, 0.10, 0.003)),
                Stream { remaining: 0.4 },
                crate::until_we_leave_the_lab(),
            ));
        } else {
            for i in 0..3 {
                part(
                    &mut commands,
                    &assets,
                    &mut materials,
                    position + Vec3::new((i as f32 - 1.0) * 0.018, 0.06, 0.0),
                    Color::srgb(0.53, 0.77, 0.76),
                    0.45,
                    0.008,
                    0.012,
                    Vec3::Y * 0.05,
                    0.45,
                );
            }
        }
    }
}
#[derive(Component)]
struct Stream {
    remaining: f32,
}
fn animate_effects(
    mut commands: Commands,
    time: Res<Time>,
    mut parts: Query<(
        Entity,
        &mut EffectPart,
        &mut Transform,
        &MeshMaterial3d<StandardMaterial>,
    )>,
    mut streams: Query<(Entity, &mut Stream)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (e, mut p, mut t, handle) in &mut parts {
        p.elapsed += time.delta_secs();
        let age = (p.elapsed / p.life).clamp(0.0, 1.0);
        t.translation += p.drift * time.delta_secs();
        t.scale = Vec3::splat(p.start + (p.end - p.start) * (1.0 - (1.0 - age).powi(3)));
        if let Some(mut m) = materials.get_mut(&handle.0) {
            m.base_color = m.base_color.with_alpha(p.alpha * (1.0 - age));
        }
        if age >= 1.0 {
            commands.entity(e).despawn();
        }
    }
    for (e, mut s) in &mut streams {
        s.remaining -= time.delta_secs();
        if s.remaining <= 0.0 {
            commands.entity(e).despawn();
        }
    }
}
fn dress_charge_lamps(
    mut commands: Commands,
    assets: Res<EffectAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    visuals: Query<(Entity, &ContainerVisual), Added<ContainerVisual>>,
    items: Query<&Container>,
) {
    for (visual, owner) in &visuals {
        let Ok(item) = items.get(owner.0) else {
            continue;
        };
        if item.kind.charge_fuse().is_some() {
            commands.spawn((
                ChargeLamp(owner.0),
                Mesh3d(assets.sphere.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgb(0.24, 0.33, 0.30),
                    unlit: true,
                    ..default()
                })),
                Transform::from_xyz(0.0, 0.011, 0.046).with_scale(Vec3::new(0.016, 0.004, 0.002)),
                ChildOf(visual),
            ));
        }
    }
}
fn animate_charge_lamps(
    time: Res<Time>,
    charges: Query<&crate::containers::ArmedCharge>,
    lamps: Query<(&ChargeLamp, &MeshMaterial3d<StandardMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (lamp, handle) in &lamps {
        if let Some(mut material) = materials.get_mut(&handle.0) {
            material.base_color = if let Ok(armed) = charges.get(lamp.0) {
                let phase = time.elapsed_secs()
                    * if armed.remaining_secs < 2.0 {
                        16.0
                    } else {
                        7.0
                    };
                if phase.sin() > 0.0 {
                    Color::srgb(1.0, 0.40, 0.12)
                } else {
                    Color::srgb(0.30, 0.09, 0.04)
                }
            } else {
                Color::srgb(0.24, 0.33, 0.30)
            };
        }
    }
}
fn animate_rituals(
    time: Res<Time>,
    roots: Query<(), With<crate::cult::CultVisual>>,
    mut children: Query<(&ChildOf, &mut Transform), Without<crate::cult::CultVisual>>,
) {
    for (parent, mut t) in &mut children {
        if roots.contains(parent.parent()) {
            t.scale = Vec3::splat(1.0 + 0.012 * (time.elapsed_secs() * 2.0).sin());
        }
    }
}

#[derive(Component)]
struct WasUnsteady(bool);
fn notice_stagger(
    mut commands: Commands,
    bodies: Query<
        (Entity, &crate::body::Bloodstream, Option<&WasUnsteady>),
        Changed<crate::body::Bloodstream>,
    >,
) {
    for (entity, blood, previous) in &bodies {
        let unsteady = blood.0.status(chem_sim::StatusKind::Drunk).intensity > 0.0;
        if unsteady && previous.is_some_and(|p| !p.0) && !blood.0.incapacitated() {
            commands.entity(entity).insert(Performance {
                kind: ActionKind::Stagger,
                remaining: 1.2,
            });
        }
        if previous.is_none_or(|p| p.0 != unsteady) {
            commands.entity(entity).insert(WasUnsteady(unsteady));
        }
    }
}

#[cfg(debug_assertions)]
pub(crate) fn clear_transients(world: &mut World) {
    let parts: Vec<_> = world
        .query_filtered::<Entity, Or<(With<EffectPart>, With<Stream>)>>()
        .iter(world)
        .collect();
    for entity in parts {
        world.despawn(entity);
    }
    let actors: Vec<_> = world
        .query_filtered::<Entity, Or<(With<Performance>, With<WasUnsteady>)>>()
        .iter(world)
        .collect();
    for entity in actors {
        world
            .entity_mut(entity)
            .remove::<(Performance, WasUnsteady)>();
    }
    world.resource_mut::<Messages<ActionCue>>().clear();
    world.resource_mut::<Messages<BlastCue>>().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .add_message::<ActionCue>()
            .add_message::<BlastCue>()
            .add_message::<WorldSfx>()
            .add_systems(Startup, load_assets)
            .add_systems(
                Update,
                (
                    receive_actions,
                    expire_performances,
                    animate_items,
                    animate_spray_triggers.after(animate_items),
                    animate_effects,
                )
                    .chain(),
            );
        app
    }
    /// A joining client sees the other player as `Player` without `Chemist`,
    /// which never leaves the server. Their beaker must still sit in their
    /// hand, not float at the carry offset; a weapon also turns with it.
    #[test]
    fn a_remote_players_items_are_held_in_their_hands() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, (tag_hand_anchors, animate_items).chain());
        let holder = app
            .world_mut()
            .spawn((crate::player::Player, GlobalTransform::default()))
            .id();
        let grip = Transform::from_xyz(-0.3, -1.0, 0.1)
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        app.world_mut().spawn((
            Name::new("hand.R"),
            GlobalTransform::from(grip),
            ChildOf(holder),
        ));
        let item_at = |app: &mut App, weapon: bool| {
            let mut item = app.world_mut().spawn((
                crate::containers::HeldBy(holder),
                crate::containers::InventorySlot {
                    owner: holder,
                    slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
                },
                GlobalTransform::default(),
            ));
            if weapon {
                item.insert(crate::combat::MeleeWeapon(crate::combat::MeleeKind::Wrench));
            }
            let item = item.id();
            app.world_mut()
                .spawn((ContainerVisual(item), Transform::default(), ChildOf(item)))
                .id()
        };
        let beaker = item_at(&mut app, false);
        let wrench = item_at(&mut app, true);
        app.update();
        app.update();

        let beaker = app.world().get::<Transform>(beaker).unwrap();
        let in_hand =
            grip.transform_point(palm_seat(crate::containers::Hand::Right, HELD_ITEM_RADIUS));
        assert!(beaker.translation.distance(in_hand) < 1e-4, "{beaker:?}");
        assert_eq!(beaker.rotation, Quat::IDENTITY, "a beaker stays upright");
        let wrench = app.world().get::<Transform>(wrench).unwrap();
        assert!(
            wrench.rotation.abs_diff_eq(grip.rotation, 1e-5),
            "{wrench:?}"
        );
    }

    /// Each hand holds on its own palm side, and a wider item sits further
    /// out so its side, not its middle, meets the hand.
    #[test]
    fn an_item_rests_against_the_palm_of_the_hand_holding_it() {
        use crate::containers::Hand;
        let right = palm_seat(Hand::Right, 0.055);
        let left = palm_seat(Hand::Left, 0.055);
        assert!(right.x < 0.0 && left.x > 0.0);
        assert_eq!(right.y, left.y);
        assert!(
            palm_seat(Hand::Right, 0.07).x < right.x,
            "a large beaker sits wider"
        );
        assert!((right.x.abs() - (0.055 + PALM_GAP)).abs() < 1e-6);
    }

    #[test]
    fn accepted_action_animates_child_without_moving_authoritative_root() {
        let mut app = app();
        let actor = app.world_mut().spawn_empty().id();
        let root_pose = Transform::from_xyz(2.0, 1.0, 3.0);
        let item = app.world_mut().spawn(root_pose).id();
        let visual = app
            .world_mut()
            .spawn((ContainerVisual(item), Transform::default(), ChildOf(item)))
            .id();
        app.world_mut().write_message(ActionCue {
            actor,
            item: Some(item),
            kind: ActionKind::Apply,
            target: Vec3::ZERO,
        });
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.2));
        app.update();
        assert_eq!(*app.world().get::<Transform>(item).unwrap(), root_pose);
        assert_ne!(
            *app.world().get::<Transform>(visual).unwrap(),
            Transform::default()
        );
        assert!(app.world().get::<Performance>(actor).is_some());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(2.0));
        app.update();
        assert!(app.world().get::<Performance>(actor).is_none());
    }
    #[test]
    fn presentation_relay_preserves_the_validated_actor_and_target() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<ActionCue>>();
        world.init_resource::<Messages<ToClients<ActionCue>>>();
        let actor = world.spawn_empty().id();
        world
            .run_system_once(move |mut commands: Commands| {
                action(
                    &mut commands,
                    ActionCue {
                        actor,
                        item: None,
                        kind: ActionKind::Pour,
                        target: Vec3::new(1.0, 2.0, 3.0),
                    },
                )
            })
            .unwrap();
        world.flush();
        let local: Vec<_> = world
            .resource_mut::<Messages<ActionCue>>()
            .drain()
            .collect();
        let remote: Vec<_> = world
            .resource_mut::<Messages<ToClients<ActionCue>>>()
            .drain()
            .collect();
        assert_eq!(local.len(), 1);
        assert_eq!(remote.len(), 1);
        assert_eq!(local[0].actor, remote[0].message.actor);
        assert_eq!(local[0].target, remote[0].message.target);
    }

    #[test]
    fn spray_has_its_own_left_and_right_hand_clips() {
        assert_eq!(ActionKind::Spray.animation(), CharacterAnimation::Spray);
        assert_eq!(
            ActionKind::Spray.first_person(),
            Some(CharacterAnimation::FpSpray)
        );
        let left = ActionKind::Spray.with_hand(crate::containers::Hand::Left);
        assert_eq!(left.animation(), CharacterAnimation::SprayL);
        assert_eq!(left.first_person(), Some(CharacterAnimation::FpSprayL));
    }

    #[test]
    fn a_spray_squeezes_its_trigger_then_releases_without_moving_the_item_root() {
        let mut app = app();
        let item = app
            .world_mut()
            .spawn((
                Transform::from_xyz(2.0, 1.0, 3.0),
                GlobalTransform::from_translation(Vec3::new(2.0, 1.0, 3.0)),
            ))
            .id();
        let visual = app
            .world_mut()
            .spawn((
                ContainerVisual(item),
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(item),
            ))
            .id();
        let trigger = app
            .world_mut()
            .spawn((SprayTrigger, Transform::default(), ChildOf(visual)))
            .id();
        app.world_mut().write_message(ActionCue {
            actor: item,
            item: Some(item),
            kind: ActionKind::Spray,
            target: Vec3::new(2.0, 1.0, 1.0),
        });
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.05));
        app.update();
        assert_ne!(
            app.world().get::<Transform>(trigger).unwrap().rotation,
            Quat::IDENTITY
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.7));
        app.update();
        assert_eq!(
            app.world().get::<Transform>(trigger).unwrap().rotation,
            Quat::IDENTITY
        );
        assert_eq!(
            app.world_mut()
                .query::<&EffectPart>()
                .iter(app.world())
                .count(),
            0
        );
        assert_eq!(
            app.world().get::<Transform>(item).unwrap().translation,
            Vec3::new(2.0, 1.0, 3.0)
        );
    }
}

/// One of an actor's two hand joints, and whose it is.
///
/// Both hands are tagged: an item is anchored to the hand its own
/// `InventorySlot` names, so a chemist carrying two things has each in the
/// right one. Crew members are matched as well as chemists, which is what
/// makes an NPC hold something with no extra rendering code.
#[derive(Component)]
struct HandAnchor {
    actor: Entity,
    hand: crate::containers::Hand,
}
fn tag_hand_anchors(
    mut commands: Commands,
    new: Query<(Entity, &Name), Added<Name>>,
    parents: Query<&ChildOf>,
    // `Player`, not `Chemist`: `Chemist` never leaves the server, so on a
    // joining client nobody's hands were tagged and every other player's
    // beaker floated at the carry offset in front of them.
    actors: Query<(), Or<(With<crate::player::Player>, With<crate::crew::CrewMember>)>>,
    alive: Query<()>,
    mut pending: Local<Vec<(Entity, crate::containers::Hand)>>,
) {
    for (entity, name) in &new {
        let hand = match name.as_str() {
            "hand.R" => crate::containers::Hand::Right,
            "hand.L" => crate::containers::Hand::Left,
            _ => continue,
        };
        pending.push((entity, hand));
    }
    pending.retain(|&(joint, hand)| {
        if !alive.contains(joint) {
            return false;
        }
        let mut cursor = joint;
        for _ in 0..32 {
            if actors.contains(cursor) {
                commands.entity(joint).insert(HandAnchor {
                    actor: cursor,
                    hand,
                });
                return false;
            }
            let Ok(parent) = parents.get(cursor) else {
                break;
            };
            cursor = parent.parent();
        }
        true
    });
}
