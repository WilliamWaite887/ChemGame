//! Small, client-local chemistry particles.
//!
//! The authoritative objects are still [`ChemicalPuddle`] and [`Bloodstream`].
//! This module only reads those replicated components and builds disposable
//! child entities from them. In particular, body particles are parented below
//! a chemist/crew root but never write that root's transform, preserving the
//! movement, interaction and replication contract used by the rest of the
//! game.
//!
//! Particles are camera-facing quads textured with soft sprites painted in
//! code at startup (no asset pipeline, no GPU-particle dependency). Each
//! emitter owns three materials, young/middle/old, and a particle steps
//! through them as it ages: that is the whole colour-over-life system, and it
//! costs at most two handle swaps per particle.
//!
//! One-shot bursts (an ignition flare, a slip splash, a corroding door, a
//! freezing floor) are derived locally from
//! replicated state edges, exactly as `audio::play_status_sfx` derives sound.
//! Persistent, cleanable scorch marks are authoritative sanitation residue.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use chem_sim::{
    Bloodstream as ChemBloodstream, ChemFamily, Reagent, ReagentEffect, Solution, StatusKind,
    WorldEffect,
};
use rand::prelude::*;

use super::status_color;
use crate::body::Bloodstream;
use crate::chem_data::ChemDb;
use crate::chem_world::{ChemicalCoat, ChemicalPuddle};
use crate::hazards::{SmokeCloud, SmokePayload};
use crate::player::Player;
use crate::AppState;

/// Mesh entities are intentionally capped: effects should make a crowded lab
/// more readable, not turn a 20-person co-op shift into a stress test.
const MAX_LIVE_PARTICLES: usize = 1400;
/// Quads are sized in "radius" units like the old spheres; a soft sprite only
/// fills the middle of its quad, so the quad is drawn this much wider.
const SPRITE_SCALE: f32 = 2.6;
/// Beyond these camera distances an emitter thins out, then stops.
const LOD_NEAR: f32 = 10.0;
const LOD_FAR: f32 = 32.0;
/// A spill draws up to this many independent layers: a fire is a white core,
/// an orange body, sparks and smoke, each with its own motion and material.
const PUDDLE_LAYERS: usize = 4;
const MAX_SPAWN_PER_EMITTER_FRAME: usize = 7;

pub(super) struct ChemicalParticlePlugin;

impl Plugin for ChemicalParticlePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<TissueSpray>()
            .init_resource::<ParticleAssets>()
            .init_resource::<ParticleMaterials>()
            .add_systems(OnExit(AppState::Playing), clear_particle_materials)
            .add_systems(
                Update,
                (
                    ensure_puddle_emitters,
                    ensure_body_emitters,
                    ensure_cloud_emitters,
                    emit_particles,
                    spawn_bursts,
                    spray_tissue,
                    present_blasts,
                    animate_particles,
                    fade_blast_effects,
                    clean_removed_emitter_materials,
                )
                    .chain()
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// Marks a mesh that is only a visual effect. The interaction ray skips it,
/// so a smoke puff drifting past the crosshair never steals the aim.
#[derive(Component)]
pub(crate) struct FxOnly;

#[derive(Resource)]
struct ParticleAssets {
    quad: Handle<Mesh>,
    shockwave: Handle<Mesh>,
    sprites: [Handle<Image>; Sprite::ALL.len()],
}

impl FromWorld for ParticleAssets {
    fn from_world(world: &mut World) -> Self {
        let (quad, shockwave) = {
            let mut meshes = world.resource_mut::<Assets<Mesh>>();
            (
                meshes.add(Rectangle::new(1.0, 1.0)),
                meshes.add(Torus::new(0.9, 1.0)),
            )
        };
        let mut images = world.resource_mut::<Assets<Image>>();
        let sprites = Sprite::ALL.map(|sprite| images.add(sprite_image(sprite)));
        Self {
            quad,
            shockwave,
            sprites,
        }
    }
}

impl ParticleAssets {
    fn sprite(&self, motion: ParticleMotion) -> Handle<Image> {
        let sprite = Sprite::of(motion);
        self.sprites[Sprite::ALL.iter().position(|s| *s == sprite).unwrap()].clone()
    }
}

/// The soft shapes every particle is drawn with. White, with the shape in the
/// alpha channel; the material tints it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sprite {
    /// A lumpy soft puff: smoke, vapour, heavy motes.
    Puff,
    /// A teardrop tongue, broad at the base.
    Flame,
    /// A hot pinpoint with a halo: sparks, embers, glints, glow motes.
    Spark,
    /// A six-armed ice crystal.
    Crystal,
    /// A bubble: thin rim and a highlight.
    Ring,
    /// A jagged bolt of current.
    Arc,
}

impl Sprite {
    const ALL: [Sprite; 6] = [
        Sprite::Puff,
        Sprite::Flame,
        Sprite::Spark,
        Sprite::Crystal,
        Sprite::Ring,
        Sprite::Arc,
    ];

    fn of(motion: ParticleMotion) -> Sprite {
        match motion {
            ParticleMotion::Flame => Sprite::Flame,
            ParticleMotion::Wisp | ParticleMotion::Fall => Sprite::Puff,
            ParticleMotion::Spark | ParticleMotion::Orbit => Sprite::Spark,
            ParticleMotion::Frost => Sprite::Crystal,
            ParticleMotion::Bubble => Sprite::Ring,
            ParticleMotion::Arc => Sprite::Arc,
        }
    }
}

const SPRITE_SIZE: u32 = 64;

fn smooth(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Coverage of `sprite` at (`u`, `v`), both in -1..1 with `v` pointing up.
fn sprite_alpha(sprite: Sprite, u: f32, v: f32) -> f32 {
    let r = (u * u + v * v).sqrt();
    let alpha = match sprite {
        Sprite::Puff => {
            let theta = v.atan2(u);
            let edge = 0.86 + 0.08 * (theta * 5.0).sin() + 0.05 * (theta * 3.0 + 1.0).cos();
            smooth(edge, 0.0, r).powf(1.6)
        }
        Sprite::Flame => {
            let t = (v + 1.0) * 0.5;
            let width = 0.62 * (1.0 - t).max(0.0).powf(0.8) * smooth(0.0, 0.22, t).max(0.35);
            smooth(width, width * 0.2, u.abs()) * smooth(1.0, 0.7, t) * smooth(0.0, 0.12, t)
        }
        Sprite::Spark => (-r * r * 16.0).exp() + 0.35 * (-r * r * 4.0).exp(),
        Sprite::Crystal => {
            let sector = std::f32::consts::PI / 3.0;
            let theta = v.atan2(u);
            let off = ((theta / sector).round() * sector - theta).abs();
            smooth(0.09, 0.0, r * off.sin()) * smooth(0.95, 0.5, r) + (-r * r * 30.0).exp()
        }
        Sprite::Ring => {
            let rim = (-((r - 0.72) / 0.11).powi(2)).exp() * 0.85;
            let shine = (-((u + 0.32).powi(2) + (v - 0.32).powi(2)) * 35.0).exp() * 0.9;
            rim + shine + smooth(0.75, 0.0, r) * 0.08
        }
        Sprite::Arc => {
            const BOLT: [(f32, f32); 7] = [
                (-0.95, 0.0),
                (-0.6, 0.22),
                (-0.3, -0.12),
                (0.0, 0.18),
                (0.28, -0.2),
                (0.6, 0.1),
                (0.95, -0.05),
            ];
            let point = Vec2::new(u, v);
            let d = BOLT
                .windows(2)
                .map(|pair| {
                    let a = Vec2::from(pair[0]);
                    let b = Vec2::from(pair[1]);
                    let along = ((point - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
                    point.distance(a + (b - a) * along)
                })
                .fold(f32::INFINITY, f32::min);
            (-(d / 0.045).powi(2)).exp() + 0.3 * (-(d / 0.16).powi(2)).exp()
        }
    };
    alpha.clamp(0.0, 1.0)
}

fn sprite_image(sprite: Sprite) -> Image {
    let size = SPRITE_SIZE as usize;
    let mut data = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let v = 1.0 - (y as f32 + 0.5) / size as f32 * 2.0;
            let alpha = (sprite_alpha(sprite, u, v) * 255.0).round() as u8;
            data.extend_from_slice(&[255, 255, 255, alpha]);
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: SPRITE_SIZE,
            height: SPRITE_SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    // The game samples nearest for its pixel-art surfaces; a soft sprite
    // magnified that way turns into visible blocks.
    image.sampler = ImageSampler::linear();
    image
}

/// Materials are private to emitters so two simultaneous mixtures retain
/// their own colors. Keep the handles here as well as on the emitters, which
/// lets `RemovedComponents` reclaim manually-created assets after a puddle or
/// visitor leaves the world.
#[derive(Resource, Default)]
struct ParticleMaterials(HashMap<Entity, StageMaterials>);

/// Young, middle-aged and old looks of one emitter's particles.
type StageMaterials = [Handle<StandardMaterial>; 3];

#[derive(Component)]
struct HasChemicalParticleEmitter;

type BodyWithoutParticleEmitter = (With<Bloodstream>, Without<HasChemicalParticleEmitter>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParticleSource {
    Puddle(Entity),
    Body(Entity),
    Cloud(Entity),
}

#[derive(Component)]
struct ChemicalParticleEmitter {
    source: ParticleSource,
    /// Which of the source's layers this emitter draws.
    layer: usize,
    materials: StageMaterials,
    carry: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParticleMotion {
    /// Rounded surface activity: ordinary organics, lubricants and foam.
    Bubble,
    /// Slow, curling vapor: gases, halogens, smoke and corrosion.
    Wisp,
    /// Crisp upward flecks: metals, useful medicine and cleaning agents.
    Spark,
    /// Hot, fast, emissive tongues.
    Flame,
    /// Cold crystals drifting down and outward.
    Frost,
    /// Unnatural circulation: radiation, mutation and perceptual effects.
    Orbit,
    /// Heavy motes sinking around sluggish or sedated bodies.
    Fall,
    /// Jittering, near-instant flickers of live current.
    Arc,
}

#[derive(Clone, Copy, Debug)]
struct ParticleProfile {
    motion: ParticleMotion,
    color: Color,
    /// What the colour has become by the end of a particle's life.
    end_color: Color,
    rate: f32,
    lifetime: f32,
    size: f32,
    speed: f32,
    spawn_radius: f32,
    min_y: f32,
    max_y: f32,
    emissive: f32,
}

impl ParticleProfile {
    fn fading_to(mut self, end_color: Color) -> Self {
        self.end_color = end_color;
        self
    }
}

#[derive(Component)]
struct ChemicalParticle {
    motion: ParticleMotion,
    velocity: Vec3,
    /// Downward acceleration: sparks and droplets fall, smoke does not.
    gravity: f32,
    /// Rotation about the view axis, so puffs and crystals do not all match.
    roll: f32,
    materials: StageMaterials,
    stage: usize,
    age: f32,
    lifetime: f32,
    phase: f32,
    drift: f32,
    spin: f32,
    base_scale: Vec3,
}

/// Opacity each life stage keeps of the motion's base opacity.
const STAGE_FADE: [f32; 3] = [1.0, 0.8, 0.45];

/// Light-emitting motion adds onto what is behind it, so a dense fire or arc
/// reads as brighter instead of as an opaque clump.
fn glows(profile: &ParticleProfile) -> bool {
    matches!(
        profile.motion,
        ParticleMotion::Flame | ParticleMotion::Spark | ParticleMotion::Arc | ParticleMotion::Orbit
    ) && profile.emissive >= 1.0
}

fn stage_material(
    profile: &ParticleProfile,
    sprite: &Handle<Image>,
    stage: usize,
) -> StandardMaterial {
    let color = blend(profile.color, profile.end_color, stage as f32 / 2.0).to_linear();
    let base_alpha = match profile.motion {
        ParticleMotion::Wisp => 0.32,
        ParticleMotion::Fall => 0.5,
        ParticleMotion::Bubble => 0.6,
        _ => 0.95,
    };
    let glow = glows(profile);
    let boost = if glow {
        (0.6 + profile.emissive * 0.25).min(2.5)
    } else {
        1.0
    };
    StandardMaterial {
        base_color: Color::LinearRgba(LinearRgba::new(
            color.red * boost,
            color.green * boost,
            color.blue * boost,
            base_alpha * STAGE_FADE[stage],
        )),
        base_color_texture: Some(sprite.clone()),
        alpha_mode: if glow {
            AlphaMode::Add
        } else {
            AlphaMode::Blend
        },
        // Hot and glowing things ignore the room's light; smoke and bubbles
        // stay matte and take it, so a puff is dark in a dark corner.
        unlit: glow || profile.emissive >= 0.5,
        perceptual_roughness: 1.0,
        reflectance: 0.0,
        cull_mode: None,
        double_sided: true,
        ..default()
    }
}

fn ensure_puddle_emitters(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut registry: ResMut<ParticleMaterials>,
    puddles: Query<Entity, (Added<ChemicalPuddle>, Without<HasChemicalParticleEmitter>)>,
) {
    for puddle in &puddles {
        for layer in 0..PUDDLE_LAYERS {
            let material = placeholder_materials(&mut materials);
            let emitter = commands
                .spawn((
                    Name::new("chemical spill particles"),
                    Transform::default(),
                    Visibility::default(),
                    ChemicalParticleEmitter {
                        source: ParticleSource::Puddle(puddle),
                        layer,
                        materials: material.clone(),
                        carry: 0.0,
                    },
                    ChildOf(puddle),
                ))
                .id();
            registry.0.insert(emitter, material);
        }
        commands.entity(puddle).insert(HasChemicalParticleEmitter);
    }
}

fn placeholder_materials(materials: &mut Assets<StandardMaterial>) -> StageMaterials {
    [(); 3].map(|_| materials.add(StandardMaterial::default()))
}

/// A release puffs out of its source while it is still emitting. The cloud
/// itself is the volume `air::volume` draws; these are the column rising from
/// the beaker, vent or charge that is making it.
fn ensure_cloud_emitters(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut registry: ResMut<ParticleMaterials>,
    clouds: Query<Entity, (Added<SmokeCloud>, Without<HasChemicalParticleEmitter>)>,
) {
    for cloud in &clouds {
        let material = placeholder_materials(&mut materials);
        let emitter = commands
            .spawn((
                Name::new("smoke cloud particles"),
                Transform::default(),
                Visibility::default(),
                ChemicalParticleEmitter {
                    source: ParticleSource::Cloud(cloud),
                    layer: 0,
                    materials: material.clone(),
                    carry: 0.0,
                },
                ChildOf(cloud),
            ))
            .id();
        registry.0.insert(emitter, material);
        commands
            .entity(cloud)
            .insert((HasChemicalParticleEmitter, Visibility::default()));
    }
}

fn cloud_profile(
    cloud: &SmokeCloud,
    payload: &SmokePayload,
    emitting: bool,
    db: &ChemDb,
) -> ParticleProfile {
    let [red, green, blue] = if payload.0.is_empty() {
        [0.62, 0.62, 0.64]
    } else {
        payload.0.color(&db.reagents)
    };
    let color = blend(
        Color::srgb(red, green, blue),
        Color::srgb(0.62, 0.62, 0.64),
        0.35,
    );
    ParticleProfile {
        motion: ParticleMotion::Wisp,
        color,
        end_color: brighten(color, 0.3),
        rate: if emitting {
            6.0 + 6.0 * cloud.footprint
        } else {
            0.0
        },
        lifetime: 3.2,
        size: 0.32,
        // Rising toward the ceiling, where the volume banks down from.
        speed: 0.35,
        spawn_radius: cloud.footprint * 0.5,
        min_y: -0.2,
        max_y: 0.6,
        emissive: 0.0,
    }
}

fn ensure_body_emitters(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut registry: ResMut<ParticleMaterials>,
    bodies: Query<(Entity, Has<Player>), BodyWithoutParticleEmitter>,
) {
    for (body, is_player) in &bodies {
        // Replicated body roots do not carry presentation components over the
        // wire. A child with inherited visibility below a root with no
        // `Visibility` triggers Bevy B0004 and has undefined propagation.
        // Preserve an intentional Hidden root while completing the hierarchy
        // for a newly-arrived NPC/player before the emitter is attached.
        commands.entity(body).insert_if_new(Visibility::default());
        let material = placeholder_materials(&mut materials);
        // A player's replicated root is at eye height while crew roots are at
        // body center. Moving only this local emitter aligns both with their
        // visible torso and leaves the authoritative root untouched.
        let offset = if is_player { -0.78 } else { 0.0 };
        let emitter = commands
            .spawn((
                Name::new("body chemistry particles"),
                Transform::from_xyz(0.0, offset, 0.0),
                Visibility::default(),
                ChemicalParticleEmitter {
                    source: ParticleSource::Body(body),
                    layer: 0,
                    materials: material.clone(),
                    carry: 0.0,
                },
                ChildOf(body),
            ))
            .id();
        registry.0.insert(emitter, material);
        commands.entity(body).insert(HasChemicalParticleEmitter);
    }
}

#[derive(Default)]
struct GroundTraits {
    clean: bool,
    corrode: bool,
    smoke: bool,
    flash: bool,
}

fn dominant_reagent<'a>(solution: &Solution, db: &'a ChemDb) -> Option<&'a Reagent> {
    solution
        .iter()
        .max_by(|(left_id, left), (right_id, right)| {
            left.as_f32()
                .partial_cmp(&right.as_f32())
                .unwrap_or(Ordering::Equal)
                .then_with(|| right_id.index().cmp(&left_id.index()))
        })
        .map(|(id, _)| db.reagents.get(id))
}

fn ground_traits(solution: &Solution, db: &ChemDb) -> GroundTraits {
    let mut traits = GroundTraits::default();
    for (id, _) in solution.iter() {
        for effect in &db.reagents.get(id).world_effects {
            match effect {
                WorldEffect::Clean { .. } | WorldEffect::Extinguish { .. } => traits.clean = true,
                WorldEffect::Corrode { .. } => traits.corrode = true,
                WorldEffect::ReleaseSmoke { .. } => traits.smoke = true,
                WorldEffect::Flash { .. } => traits.flash = true,
                WorldEffect::Ignite { .. }
                | WorldEffect::Slippery { .. }
                | WorldEffect::Flammable { .. }
                | WorldEffect::Chill { .. }
                | WorldEffect::ExpandFoam { .. }
                | WorldEffect::Aura { .. }
                | WorldEffect::Glow { .. }
                | WorldEffect::Electrify { .. }
                | WorldEffect::Sticky { .. }
                | WorldEffect::Nourish { .. } => {}
            }
        }
    }
    traits
}

fn family_motion(family: ChemFamily) -> ParticleMotion {
    match family {
        ChemFamily::Metal => ParticleMotion::Spark,
        ChemFamily::GasNonmetal | ChemFamily::Halogen | ChemFamily::AcidBaseBuffer => {
            ParticleMotion::Wisp
        }
        ChemFamily::Radioactive => ParticleMotion::Orbit,
        ChemFamily::Organic | ChemFamily::Industrial | ChemFamily::Unclassified => {
            ParticleMotion::Bubble
        }
    }
}

fn brighten(color: Color, amount: f32) -> Color {
    let color = color.to_srgba();
    Color::srgb(
        color.red + (1.0 - color.red) * amount,
        color.green + (1.0 - color.green) * amount,
        color.blue + (1.0 - color.blue) * amount,
    )
}

fn blend(left: Color, right: Color, right_weight: f32) -> Color {
    let left = left.to_srgba();
    let right = right.to_srgba();
    let weight = right_weight.clamp(0.0, 1.0);
    Color::srgb(
        left.red + (right.red - left.red) * weight,
        left.green + (right.green - left.green) * weight,
        left.blue + (right.blue - left.blue) * weight,
    )
}

/// The spill's most important layer, the one tests mean.
#[cfg(test)]
fn puddle_profile(puddle: &ChemicalPuddle, db: &ChemDb) -> Option<ParticleProfile> {
    puddle_layers(puddle, db).into_iter().next()
}

/// Strongest authored value among the spill's reagents for one effect kind.
fn effect_strength(
    solution: &Solution,
    db: &ChemDb,
    pick: impl Fn(&WorldEffect) -> Option<f32>,
) -> f32 {
    let mut best = 0.0f32;
    for (id, _) in solution.iter() {
        for effect in &db.reagents.get(id).world_effects {
            if let Some(value) = pick(effect) {
                best = best.max(value);
            }
        }
    }
    best
}

/// One extra layer laid over the spill. `height` lifts the band particles
/// spawn in; `spread` widens it past the puddle's own edge (fumes, auras).
#[allow(clippy::too_many_arguments)]
fn layer(
    puddle: &ChemicalPuddle,
    motion: ParticleMotion,
    color: Color,
    rate: f32,
    lifetime: f32,
    size: f32,
    speed: f32,
    emissive: f32,
    height: f32,
    spread: f32,
) -> ParticleProfile {
    let floor = puddle.foam_height.max(0.018);
    ParticleProfile {
        motion,
        color,
        end_color: color,
        rate: rate * (0.62 + puddle.radius * 0.48),
        lifetime,
        size,
        speed,
        spawn_radius: (puddle.radius * 0.88 * spread).max(0.12),
        min_y: floor + 0.015,
        max_y: floor + 0.08 + height,
        emissive,
    }
}

/// Every visual layer a spill currently has, most important first. A fire
/// scales with how hot it really is; a spill being heated glows and throws
/// embers before it catches, so a fuse burning toward thermite is readable.
fn puddle_layers(puddle: &ChemicalPuddle, db: &ChemDb) -> Vec<ParticleProfile> {
    let mut layers = Vec::new();
    if puddle.solution.is_empty() {
        return layers;
    }
    if puddle.ignited {
        let heat = puddle.ignition_intensity.clamp(0.75, 4.0);
        // White-hot core, orange body, then the debris of the fire.
        layers.push(
            layer(
                puddle,
                ParticleMotion::Flame,
                Color::srgb(1.0, 0.92, 0.66),
                16.0 * heat,
                0.42,
                0.08 + heat * 0.025,
                0.9 + heat * 0.25,
                5.0,
                0.0,
                0.7,
            )
            .fading_to(Color::srgb(1.0, 0.42, 0.06)),
        );
        layers.push(
            layer(
                puddle,
                ParticleMotion::Flame,
                Color::srgb(1.0, 0.36, 0.05),
                18.0 * heat,
                0.75,
                0.13 + heat * 0.04,
                0.75 + heat * 0.2,
                3.0,
                0.05,
                1.0,
            )
            .fading_to(Color::srgb(0.55, 0.05, 0.01)),
        );
        if heat >= 1.8 {
            layers.push(
                layer(
                    puddle,
                    ParticleMotion::Spark,
                    Color::srgb(1.0, 0.78, 0.35),
                    9.0 * heat,
                    0.9,
                    0.016,
                    1.6 + heat * 0.3,
                    4.0,
                    0.05,
                    0.8,
                )
                .fading_to(Color::srgb(1.0, 0.25, 0.04)),
            );
        }
        layers.push(
            layer(
                puddle,
                ParticleMotion::Wisp,
                Color::srgb(0.20, 0.19, 0.18),
                4.0 + heat * 2.0,
                2.4,
                0.12 + heat * 0.03,
                0.55,
                0.0,
                0.6,
                0.8,
            )
            .fading_to(Color::srgb(0.42, 0.41, 0.40)),
        );
        layers.truncate(PUDDLE_LAYERS);
        return layers;
    }

    if let Some(base) = base_layer(puddle, db) {
        layers.push(base);
    }
    let temperature = puddle.solution.temperature.0;
    if temperature > 450.0 {
        // Heating toward ignition: a dull red shimmer that brightens.
        let glow = ((temperature - 450.0) / 400.0).clamp(0.0, 1.0);
        layers.push(layer(
            puddle,
            ParticleMotion::Spark,
            blend(
                Color::srgb(0.8, 0.12, 0.02),
                Color::srgb(1.0, 0.75, 0.3),
                glow,
            ),
            3.0 + glow * 10.0,
            0.8,
            0.018,
            0.5 + glow,
            1.5 + glow * 3.0,
            0.02,
            0.9,
        ));
    }
    let charge = effect_strength(&puddle.solution, db, |effect| match effect {
        WorldEffect::Electrify { intensity } => Some(*intensity),
        _ => None,
    });
    if charge > 0.0 {
        layers.push(layer(
            puddle,
            ParticleMotion::Arc,
            Color::srgb(0.62, 0.86, 1.0),
            10.0 * charge,
            0.12,
            0.022,
            0.0,
            6.0,
            0.25,
            1.0,
        ));
    }
    for (id, _) in puddle.solution.iter() {
        for effect in &db.reagents.get(id).world_effects {
            if let WorldEffect::Aura {
                status,
                radius,
                intensity,
            } = *effect
            {
                let spread = (radius / puddle.radius.max(0.2)).clamp(1.0, 4.0);
                let motion = status_motion(status);
                layers.push(layer(
                    puddle,
                    if motion == ParticleMotion::Orbit {
                        ParticleMotion::Orbit
                    } else {
                        ParticleMotion::Wisp
                    },
                    blend(status_color(status), Color::WHITE, 0.15),
                    3.0 + intensity * 4.0,
                    2.2,
                    0.035,
                    0.22,
                    if motion == ParticleMotion::Orbit {
                        1.4
                    } else {
                        0.25
                    },
                    0.6,
                    spread,
                ));
            }
        }
    }
    let glow = effect_strength(&puddle.solution, db, |effect| match effect {
        WorldEffect::Glow { intensity, .. } => Some(*intensity),
        _ => None,
    });
    if glow > 0.0 {
        let [red, green, blue] = puddle.solution.color(&db.reagents);
        layers.push(layer(
            puddle,
            ParticleMotion::Orbit,
            brighten(Color::srgb(red, green, blue), 0.35),
            3.0 + glow * 4.0,
            1.8,
            0.022,
            0.18,
            2.0 + glow * 2.0,
            0.25,
            1.0,
        ));
    }
    if puddle.slip_strength > 0.0 {
        // Glints skating across a slick surface.
        layers.push(layer(
            puddle,
            ParticleMotion::Spark,
            Color::srgb(0.92, 0.97, 1.0),
            1.5 + puddle.slip_strength * 2.0,
            0.35,
            0.012,
            0.05,
            1.6,
            0.0,
            1.0,
        ));
    }
    let drag = effect_strength(&puddle.solution, db, |effect| match effect {
        WorldEffect::Sticky { strength } => Some(*strength),
        _ => None,
    });
    if drag > 0.0 {
        let [red, green, blue] = puddle.solution.color(&db.reagents);
        layers.push(layer(
            puddle,
            ParticleMotion::Bubble,
            Color::srgb(red, green, blue),
            2.0 + drag * 2.0,
            2.4,
            0.06,
            0.04,
            0.0,
            0.0,
            0.9,
        ));
    }
    layers.truncate(PUDDLE_LAYERS);
    layers
}

/// The spill's ordinary ground effect, before any live hazard is layered on.
fn base_layer(puddle: &ChemicalPuddle, db: &ChemDb) -> Option<ParticleProfile> {
    let [red, green, blue] = puddle.solution.color(&db.reagents);
    let chemical_color = brighten(Color::srgb(red, green, blue), 0.18);
    let family = dominant_reagent(&puddle.solution, db)
        .map(|reagent| reagent.family)
        .unwrap_or_default();
    let traits = ground_traits(&puddle.solution, db);

    let (motion, color, rate, lifetime, size, speed, emissive) = if puddle.chill_intensity > 0.0 {
        (
            ParticleMotion::Frost,
            blend(chemical_color, Color::srgb(0.62, 0.91, 1.0), 0.62),
            8.0,
            1.35,
            0.032,
            0.17,
            0.55,
        )
    } else if puddle.foam_height > 0.0 {
        (
            ParticleMotion::Bubble,
            brighten(chemical_color, 0.40),
            11.0,
            1.2,
            0.055,
            0.32,
            0.18,
        )
    } else if traits.corrode || traits.smoke {
        (
            ParticleMotion::Wisp,
            blend(chemical_color, Color::srgb(0.72, 0.90, 0.40), 0.18),
            8.0,
            1.65,
            0.045,
            0.30,
            0.30,
        )
    } else if puddle.cleaner || traits.clean || traits.flash {
        (
            ParticleMotion::Spark,
            blend(chemical_color, Color::WHITE, 0.52),
            6.5,
            0.85,
            0.026,
            0.62,
            1.1,
        )
    } else if puddle.flammable_remaining > 0.0 {
        (
            ParticleMotion::Wisp,
            blend(chemical_color, Color::srgb(1.0, 0.58, 0.12), 0.28),
            5.0,
            1.55,
            0.037,
            0.24,
            0.38,
        )
    } else {
        let motion = family_motion(family);
        (
            motion,
            chemical_color,
            match motion {
                ParticleMotion::Spark => 4.2,
                ParticleMotion::Wisp => 3.5,
                ParticleMotion::Orbit => 4.8,
                _ => 3.0,
            },
            1.35,
            0.032,
            0.25,
            if motion == ParticleMotion::Orbit {
                0.8
            } else {
                0.12
            },
        )
    };

    Some(ParticleProfile {
        motion,
        color,
        end_color: color,
        rate: rate * (0.62 + puddle.radius * 0.48),
        lifetime,
        size,
        speed,
        spawn_radius: (puddle.radius * 0.88).max(0.12),
        min_y: puddle.foam_height.max(0.018) + 0.015,
        max_y: puddle.foam_height.max(0.018) + 0.08,
        emissive,
    })
}

fn status_priority(kind: StatusKind) -> u8 {
    match kind {
        StatusKind::Burning => 100,
        StatusKind::Chilled => 96,
        StatusKind::Irradiated => 94,
        StatusKind::Mutating => 92,
        StatusKind::Choking => 90,
        StatusKind::RadiationShield => 86,
        StatusKind::Obscured => 84,
        StatusKind::Hallucinating => 82,
        StatusKind::Paranoid => 80,
        StatusKind::Sedated => 78,
        StatusKind::Drunk => 76,
        StatusKind::Unsteady => 74,
        StatusKind::Concussed => 73,
        StatusKind::Hastened => 72,
        StatusKind::Focused => 70,
        StatusKind::Stabilized => 68,
        StatusKind::Analgesic => 66,
        StatusKind::Blurred => 64,
        StatusKind::Sluggish => 62,
        StatusKind::Muted => 60,
        StatusKind::Pacified => 58,
        StatusKind::Euphoric => 56,
        StatusKind::Happiness => 54,
        StatusKind::Sadness => 52,
        StatusKind::KnockedDown => 50,
        StatusKind::Allergic => 48,
    }
}

fn status_motion(kind: StatusKind) -> ParticleMotion {
    match kind {
        StatusKind::Burning => ParticleMotion::Flame,
        StatusKind::Chilled => ParticleMotion::Frost,
        StatusKind::Irradiated
        | StatusKind::RadiationShield
        | StatusKind::Mutating
        | StatusKind::Hallucinating => ParticleMotion::Orbit,
        StatusKind::Choking | StatusKind::Obscured | StatusKind::Muted | StatusKind::Paranoid => {
            ParticleMotion::Wisp
        }
        StatusKind::Sluggish | StatusKind::Sedated | StatusKind::Sadness => ParticleMotion::Fall,
        StatusKind::Hastened
        | StatusKind::Stabilized
        | StatusKind::Analgesic
        | StatusKind::Focused
        | StatusKind::Pacified => ParticleMotion::Spark,
        StatusKind::Blurred
        | StatusKind::Unsteady
        | StatusKind::KnockedDown
        | StatusKind::Concussed
        | StatusKind::Drunk
        | StatusKind::Euphoric
        | StatusKind::Happiness
        | StatusKind::Allergic => ParticleMotion::Bubble,
    }
}

fn effect_motion(reagent: &Reagent) -> ParticleMotion {
    let mut helpful = false;
    let mut cleansing = false;
    for effect in &reagent.effects {
        match effect {
            ReagentEffect::Harm(..)
            | ReagentEffect::VolumeScaledHarm(..)
            | ReagentEffect::Contact(..)
            | ReagentEffect::ConditionalHarm { .. }
            | ReagentEffect::AccumulatedHarm(..)
            | ReagentEffect::DelayedHarm { .. }
            | ReagentEffect::MedicinePurge(..) => return ParticleMotion::Wisp,
            ReagentEffect::Heal(..)
            | ReagentEffect::TopicalHeal(..)
            | ReagentEffect::ConditionalHeal { .. }
            | ReagentEffect::CriticalHeal(..) => helpful = true,
            ReagentEffect::Counter { .. } | ReagentEffect::Purge(..) => cleansing = true,
            ReagentEffect::Status { .. } | ReagentEffect::DelayedStatus { .. } => {}
        }
    }
    if cleansing {
        ParticleMotion::Orbit
    } else if helpful {
        ParticleMotion::Spark
    } else {
        family_motion(reagent.family)
    }
}

fn strongest_status(blood: &ChemBloodstream) -> Option<(StatusKind, f32)> {
    blood
        .active_statuses()
        .filter(|(_, state)| state.remaining > 0.0 && state.intensity > 0.0)
        .max_by(|(left_kind, left), (right_kind, right)| {
            status_priority(*left_kind)
                .cmp(&status_priority(*right_kind))
                .then_with(|| {
                    left.intensity
                        .partial_cmp(&right.intensity)
                        .unwrap_or(Ordering::Equal)
                })
        })
        .map(|(kind, state)| (kind, state.intensity))
}

fn body_profile(
    blood: &ChemBloodstream,
    coat: Option<&ChemicalCoat>,
    db: &ChemDb,
) -> Option<ParticleProfile> {
    let status = strongest_status(blood);
    // A status (flames, frost) outranks wet clothes; wet clothes outrank
    // what is quietly in the blood.
    if let Some(coat) = coat.filter(|coat| status.is_none() && !coat.solution.is_empty()) {
        return Some(coat_profile(coat, db));
    }
    let reagent = dominant_reagent(&blood.blood, db);
    if status.is_none() && reagent.is_none() {
        return None;
    }

    let chemical_color = if blood.blood.is_empty() {
        status_color(status?.0)
    } else {
        let [red, green, blue] = blood.blood.color(&db.reagents);
        brighten(Color::srgb(red, green, blue), 0.20)
    };
    let (motion, color, intensity) = match status {
        Some((kind, intensity)) => (
            status_motion(kind),
            blend(chemical_color, status_color(kind), 0.38),
            intensity,
        ),
        None => (
            effect_motion(reagent.expect("checked above")),
            chemical_color,
            0.45,
        ),
    };
    let volume = blood.blood.total_volume().as_f32();
    let rate = (2.1 + intensity.min(3.0) * 1.7 + volume.sqrt() * 0.32).min(9.5);
    let (lifetime, size, speed, emissive) = match motion {
        ParticleMotion::Flame => (0.72, 0.052, 0.86, 3.2),
        ParticleMotion::Frost => (1.45, 0.029, 0.18, 0.65),
        ParticleMotion::Orbit => (1.65, 0.032, 0.55, 0.85),
        ParticleMotion::Wisp => (1.55, 0.040, 0.28, 0.28),
        ParticleMotion::Spark => (0.92, 0.026, 0.65, 1.05),
        ParticleMotion::Fall => (1.25, 0.038, 0.22, 0.10),
        ParticleMotion::Bubble => (1.20, 0.038, 0.30, 0.18),
        ParticleMotion::Arc => (0.12, 0.022, 0.0, 6.0),
    };

    Some(ParticleProfile {
        motion,
        color,
        end_color: color,
        rate,
        lifetime,
        size,
        speed,
        spawn_radius: 0.43,
        min_y: -0.66,
        max_y: 0.72,
        emissive,
    })
}

/// Somebody sprayed or splashed: the coat drips off them in its own colour.
fn coat_profile(coat: &ChemicalCoat, db: &ChemDb) -> ParticleProfile {
    let [red, green, blue] = coat.solution.color(&db.reagents);
    let color = Color::srgb(red, green, blue);
    ParticleProfile {
        motion: ParticleMotion::Fall,
        color,
        end_color: color,
        rate: (2.0 + coat.solution.total_volume().as_f32() * 1.2).min(6.0),
        lifetime: 0.9,
        size: 0.03,
        speed: 0.6,
        spawn_radius: 0.35,
        min_y: -0.6,
        max_y: 0.6,
        emissive: 0.1,
    }
}

fn source_profile(
    source: ParticleSource,
    layer: usize,
    db: &ChemDb,
    puddles: &Query<&ChemicalPuddle>,
    bodies: &Query<(&Bloodstream, Option<&ChemicalCoat>)>,
    clouds: &Query<(&SmokeCloud, &SmokePayload)>,
    air: Option<&crate::air::AirSim>,
) -> Option<ParticleProfile> {
    match source {
        ParticleSource::Puddle(entity) => puddles
            .get(entity)
            .ok()
            .and_then(|puddle| puddle_layers(puddle, db).into_iter().nth(layer)),
        ParticleSource::Body(entity) => bodies
            .get(entity)
            .ok()
            .and_then(|(blood, coat)| body_profile(&blood.0, coat, db)),
        ParticleSource::Cloud(entity) => clouds.get(entity).ok().map(|(cloud, payload)| {
            let emitting = air.is_some_and(|sim| {
                sim.plume_of(entity)
                    .is_some_and(|id| sim.air.is_emitting(id))
            });
            cloud_profile(cloud, payload, emitting, db)
        }),
    }
}

fn update_materials(
    materials: &mut Assets<StandardMaterial>,
    handles: &StageMaterials,
    profile: &ParticleProfile,
    assets: &ParticleAssets,
) {
    let sprite = assets.sprite(profile.motion);
    for (stage, handle) in handles.iter().enumerate() {
        let next = stage_material(profile, &sprite, stage);
        if materials.get(handle).is_some_and(|current| {
            current.base_color == next.base_color
                && current.alpha_mode == next.alpha_mode
                && current.unlit == next.unlit
                && current.base_color_texture == next.base_color_texture
        }) {
            continue;
        }
        if let Some(mut material) = materials.get_mut(handle) {
            *material = next;
        }
    }
}

/// One particle, in its parent's space (an emitter) or the world's (a burst).
#[allow(clippy::too_many_arguments)]
fn spawn_particle(
    commands: &mut Commands,
    assets: &ParticleAssets,
    handles: &StageMaterials,
    profile: &ParticleProfile,
    position: Vec3,
    velocity: Vec3,
    gravity: f32,
    parent: Option<Entity>,
    rng: &mut impl Rng,
) {
    let shape = match profile.motion {
        ParticleMotion::Flame => Vec3::new(1.0, 1.55, 1.0),
        ParticleMotion::Arc => Vec3::new(rng.random_range(2.5..4.5), 1.2, 1.0),
        ParticleMotion::Spark | ParticleMotion::Orbit => Vec3::splat(0.9),
        _ => Vec3::ONE,
    };
    let base_scale = shape * profile.size * SPRITE_SCALE * rng.random_range(0.72..1.28);
    let (roll, spin) = match profile.motion {
        // Flames stay upright, with only a flicker of lean.
        ParticleMotion::Flame => (rng.random_range(-0.15..0.15), 0.0),
        ParticleMotion::Frost => (
            rng.random_range(0.0..std::f32::consts::TAU),
            rng.random_range(-3.0..3.0),
        ),
        ParticleMotion::Wisp | ParticleMotion::Fall => (
            rng.random_range(0.0..std::f32::consts::TAU),
            rng.random_range(-0.6..0.6),
        ),
        _ => (rng.random_range(0.0..std::f32::consts::TAU), 0.0),
    };
    let mut entity = commands.spawn((
        Mesh3d(assets.quad.clone()),
        MeshMaterial3d(handles[0].clone()),
        Transform::from_translation(position).with_scale(base_scale),
        Visibility::default(),
        FxOnly,
        ChemicalParticle {
            motion: profile.motion,
            velocity,
            gravity,
            roll,
            materials: handles.clone(),
            stage: 0,
            age: 0.0,
            lifetime: profile.lifetime * rng.random_range(0.82..1.18),
            phase: rng.random_range(0.0..std::f32::consts::TAU),
            drift: rng.random_range(1.7..3.5),
            spin,
            base_scale,
        },
    ));
    match parent {
        Some(parent) => {
            entity.insert(ChildOf(parent));
        }
        None => {
            entity.insert(crate::until_we_leave_the_lab());
        }
    }
}

/// Thins an emitter with distance from the camera: full detail up close,
/// none past `LOD_FAR`.
fn lod(distance: f32) -> f32 {
    if distance <= LOD_NEAR {
        1.0
    } else {
        (1.0 - (distance - LOD_NEAR) / (LOD_FAR - LOD_NEAR)).clamp(0.0, 1.0) * 0.75
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_particles(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    assets: Res<ParticleAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    puddles: Query<&ChemicalPuddle>,
    bodies: Query<(&Bloodstream, Option<&ChemicalCoat>)>,
    clouds: Query<(&SmokeCloud, &SmokePayload)>,
    air: Option<Res<crate::air::AirSim>>,
    cameras: Query<&GlobalTransform, With<crate::player::PlayerCamera>>,
    live_particles: Query<(), With<ChemicalParticle>>,
    mut emitters: Query<(Entity, &mut ChemicalParticleEmitter, &GlobalTransform)>,
) {
    let mut room = MAX_LIVE_PARTICLES.saturating_sub(live_particles.iter().count());
    if room == 0 {
        return;
    }
    let eye = cameras.iter().next().map(GlobalTransform::translation);

    let dt = time.delta_secs().min(0.1);
    let mut rng = rand::rng();
    for (emitter_entity, mut emitter, at) in &mut emitters {
        let Some(profile) = source_profile(
            emitter.source,
            emitter.layer,
            db.as_ref(),
            &puddles,
            &bodies,
            &clouds,
            air.as_deref(),
        ) else {
            emitter.carry = 0.0;
            continue;
        };
        update_materials(materials.as_mut(), &emitter.materials, &profile, &assets);

        let detail = eye.map_or(1.0, |eye| lod(eye.distance(at.translation())));
        emitter.carry = (emitter.carry + profile.rate * detail * dt).min(2.0);
        let count = (emitter.carry.floor() as usize)
            .min(MAX_SPAWN_PER_EMITTER_FRAME)
            .min(room);
        emitter.carry -= count as f32;
        room -= count;

        // World up in the emitter's frame. A film's emitter lies in the wall
        // or ceiling; its flames and smoke still rise.
        let up = at.rotation().inverse() * Vec3::Y;
        for _ in 0..count {
            let angle = rng.random_range(0.0..std::f32::consts::TAU);
            let radius = profile.spawn_radius * rng.random::<f32>().sqrt();
            let y = rng.random_range(profile.min_y..=profile.max_y);
            let position = Vec3::new(angle.cos() * radius, y, angle.sin() * radius);
            let tangent = Vec3::new(-angle.sin(), 0.0, angle.cos());
            let random_drift = Vec3::new(
                rng.random_range(-0.24..0.24),
                0.0,
                rng.random_range(-0.24..0.24),
            );
            let velocity = match profile.motion {
                ParticleMotion::Bubble | ParticleMotion::Wisp => {
                    random_drift * profile.speed + up * profile.speed
                }
                ParticleMotion::Spark => random_drift * profile.speed * 0.55 + up * profile.speed,
                ParticleMotion::Flame => random_drift * profile.speed * 0.32 + up * profile.speed,
                ParticleMotion::Frost => random_drift * profile.speed - up * profile.speed,
                ParticleMotion::Orbit => tangent * profile.speed + up * profile.speed * 0.12,
                ParticleMotion::Fall => random_drift * profile.speed * 0.5 - up * profile.speed,
                ParticleMotion::Arc => Vec3::ZERO,
            };
            let gravity = if profile.motion == ParticleMotion::Spark {
                0.55
            } else {
                0.0
            };
            spawn_particle(
                &mut commands,
                &assets,
                &emitter.materials,
                &profile,
                position,
                velocity,
                gravity,
                Some(emitter_entity),
                &mut rng,
            );
        }
        if room == 0 {
            break;
        }
    }
}

/// A short-lived look for a one-shot burst.
fn burst_profile(
    motion: ParticleMotion,
    color: Color,
    end_color: Color,
    size: f32,
    lifetime: f32,
    emissive: f32,
    spawn_radius: f32,
) -> ParticleProfile {
    ParticleProfile {
        motion,
        color,
        end_color,
        rate: 0.0,
        lifetime,
        size,
        speed: 0.0,
        spawn_radius,
        min_y: 0.02,
        max_y: 0.15,
        emissive,
    }
}

/// Throws `count` particles out of `at`: outward, upward, then falling under
/// `gravity`. Burst materials belong to their particles alone and are freed
/// with the last of them.
#[allow(clippy::too_many_arguments)]
fn burst(
    commands: &mut Commands,
    assets: &ParticleAssets,
    materials: &mut Assets<StandardMaterial>,
    at: Vec3,
    profile: ParticleProfile,
    count: usize,
    outward: f32,
    upward: f32,
    gravity: f32,
) {
    burst_toward(
        commands,
        assets,
        materials,
        at,
        profile,
        count,
        (outward, upward, gravity),
        Vec3::ZERO,
    );
}

/// [`burst`], with every particle also thrown along `push`.
#[allow(clippy::too_many_arguments)]
fn burst_toward(
    commands: &mut Commands,
    assets: &ParticleAssets,
    materials: &mut Assets<StandardMaterial>,
    at: Vec3,
    profile: ParticleProfile,
    count: usize,
    (outward, upward, gravity): (f32, f32, f32),
    push: Vec3,
) {
    let sprite = assets.sprite(profile.motion);
    let handles = [0, 1, 2].map(|stage| materials.add(stage_material(&profile, &sprite, stage)));
    let mut rng = rand::rng();
    for _ in 0..count {
        let angle = rng.random_range(0.0..std::f32::consts::TAU);
        let direction = Vec3::new(angle.cos(), 0.0, angle.sin());
        let position = at
            + direction * profile.spawn_radius * rng.random::<f32>().sqrt()
            + Vec3::Y * rng.random_range(profile.min_y..=profile.max_y);
        let velocity = direction * outward * rng.random_range(0.5..1.0)
            + Vec3::Y * upward * rng.random_range(0.6..1.2)
            + push * rng.random_range(0.6..1.1);
        spawn_particle(
            commands, assets, &handles, &profile, position, velocity, gravity, None, &mut rng,
        );
    }
}

/// Blob tissue reacting to a blow, chemistry or fire. `blob` asks; this
/// module owns the particles and their budget.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct TissueSpray {
    pub(crate) at: Vec3,
    pub(crate) direction: Vec3,
    pub(crate) kind: SprayKind,
    pub(crate) strength: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SprayKind {
    /// Pale fluid out of torn tissue.
    Fluid,
    /// Eroded flecks sloughing off, and a curl of fume.
    Fragments,
    /// Tongues of flame off burning tissue.
    Flame,
    /// The whole mass bursting.
    Burst,
}

fn spray_tissue(
    mut commands: Commands,
    assets: Res<ParticleAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut sprays: MessageReader<TissueSpray>,
    live: Query<(), With<ChemicalParticle>>,
) {
    let mut room = MAX_LIVE_PARTICLES.saturating_sub(live.iter().count());
    for spray in sprays.read() {
        let strength = spray.strength.clamp(0.2, 2.0);
        let (profile, count, motion, push) = match spray.kind {
            SprayKind::Fluid => (
                burst_profile(
                    ParticleMotion::Fall,
                    Color::srgb(0.93, 0.95, 0.78),
                    Color::srgb(0.72, 0.78, 0.55),
                    0.035,
                    0.7,
                    0.0,
                    0.1,
                ),
                (10.0 * strength) as usize,
                (0.8, 1.4, 6.0),
                2.2,
            ),
            SprayKind::Fragments => (
                burst_profile(
                    ParticleMotion::Fall,
                    Color::srgb(0.55, 0.62, 0.25),
                    Color::srgb(0.32, 0.30, 0.16),
                    0.045,
                    1.1,
                    0.0,
                    0.35,
                ),
                (8.0 * strength) as usize,
                (0.6, 0.5, 4.0),
                0.4,
            ),
            SprayKind::Flame => (
                burst_profile(
                    ParticleMotion::Flame,
                    Color::srgb(1.0, 0.9, 0.6),
                    Color::srgb(1.0, 0.32, 0.06),
                    0.09,
                    0.45,
                    4.0,
                    0.3 * strength,
                ),
                (2.0 * strength).ceil() as usize,
                (0.2, 1.2, 0.0),
                0.0,
            ),
            SprayKind::Burst => (
                burst_profile(
                    ParticleMotion::Fall,
                    Color::srgb(0.9, 0.93, 0.72),
                    Color::srgb(0.5, 0.55, 0.32),
                    0.06,
                    0.9,
                    0.0,
                    0.4 * strength,
                ),
                (22.0 * strength) as usize,
                (2.4, 2.0, 7.0),
                0.0,
            ),
        };
        let count = count.min(room);
        if count == 0 {
            continue;
        }
        room -= count;
        burst_toward(
            &mut commands,
            &assets,
            &mut materials,
            spray.at,
            profile,
            count,
            motion,
            spray.direction.normalize_or_zero() * push,
        );
    }
}

#[derive(Clone, Copy, Default)]
struct SpillMemo {
    ignited: bool,
    chilled: bool,
}

/// One-shot moments, read off replicated state on every peer: a spill
/// catching fire, a floor freezing, somebody going down, a door corroding.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn spawn_bursts(
    mut commands: Commands,
    db: Res<ChemDb>,
    assets: Res<ParticleAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    bodies: Query<(Entity, &Transform, &Bloodstream, Has<Player>), Without<ChemicalPuddle>>,
    corroded: Query<&Transform, (Added<crate::door::Corroded>, Without<ChemicalPuddle>)>,
    mut spills: Local<HashMap<Entity, SpillMemo>>,
    mut downed: Local<HashSet<Entity>>,
) {
    let mut seen = HashSet::new();
    for (entity, transform, puddle) in &puddles {
        seen.insert(entity);
        let at = transform.translation;
        let memo = spills.entry(entity).or_default();
        if puddle.ignited && !memo.ignited {
            let spread = puddle.radius * 0.6;
            burst(
                &mut commands,
                &assets,
                &mut materials,
                at,
                burst_profile(
                    ParticleMotion::Flame,
                    Color::srgb(1.0, 0.92, 0.66),
                    Color::srgb(1.0, 0.3, 0.05),
                    0.12,
                    0.5,
                    4.0,
                    spread,
                ),
                18,
                1.2,
                1.6,
                0.0,
            );
            burst(
                &mut commands,
                &assets,
                &mut materials,
                at,
                burst_profile(
                    ParticleMotion::Spark,
                    Color::srgb(1.0, 0.85, 0.45),
                    Color::srgb(1.0, 0.25, 0.05),
                    0.02,
                    0.9,
                    4.0,
                    spread,
                ),
                16,
                2.2,
                2.5,
                4.0,
            );
        }
        let chilled = puddle.chill_intensity > 0.0;
        if chilled && !memo.chilled {
            burst(
                &mut commands,
                &assets,
                &mut materials,
                at,
                burst_profile(
                    ParticleMotion::Frost,
                    Color::srgb(0.75, 0.95, 1.0),
                    Color::srgb(0.92, 1.0, 1.0),
                    0.05,
                    1.0,
                    0.6,
                    puddle.radius * 0.8,
                ),
                20,
                1.0,
                0.6,
                1.5,
            );
        }
        memo.ignited = puddle.ignited;
        memo.chilled = chilled;
    }
    // Persistent burn marks are authority-owned FloorResidue, not local FX.
    spills.retain(|entity, _| seen.contains(entity));

    let mut still_down = HashSet::new();
    for (entity, transform, blood, player) in &bodies {
        if !blood.0.knocked_down() {
            continue;
        }
        still_down.insert(entity);
        if downed.contains(&entity) {
            continue;
        }
        let root = transform.translation;
        let feet = Vec3::new(
            root.x,
            root.y
                - if player {
                    crate::player::EYE_HEIGHT
                } else {
                    crate::crew::BODY_OFFSET
                },
            root.z,
        );
        let color = puddles
            .iter()
            .filter(|(_, spill, _)| spill.translation.distance(feet) < 1.5)
            .min_by(|(_, a, _), (_, b, _)| {
                a.translation
                    .distance(feet)
                    .total_cmp(&b.translation.distance(feet))
            })
            .map_or(Color::srgb(0.7, 0.8, 0.95), |(_, _, spill)| {
                let [red, green, blue] = spill.solution.color(&db.reagents);
                brighten(Color::srgb(red, green, blue), 0.2)
            });
        burst(
            &mut commands,
            &assets,
            &mut materials,
            feet,
            burst_profile(ParticleMotion::Spark, color, color, 0.03, 0.6, 0.2, 0.3),
            16,
            1.8,
            1.8,
            6.0,
        );
    }
    *downed = still_down;

    for transform in &corroded {
        let at = transform.translation + Vec3::Y * 0.9;
        burst(
            &mut commands,
            &assets,
            &mut materials,
            at,
            burst_profile(
                ParticleMotion::Wisp,
                Color::srgb(0.70, 0.90, 0.40),
                Color::srgb(0.55, 0.60, 0.50),
                0.12,
                1.4,
                0.0,
                0.4,
            ),
            10,
            0.4,
            0.5,
            0.0,
        );
        burst(
            &mut commands,
            &assets,
            &mut materials,
            at,
            burst_profile(
                ParticleMotion::Spark,
                Color::srgb(0.95, 1.0, 0.55),
                Color::srgb(0.5, 0.8, 0.2),
                0.018,
                0.7,
                2.5,
                0.4,
            ),
            14,
            1.5,
            1.0,
            3.0,
        );
    }
}

/// Most blasts drawn in one frame; a chain of charges should not each get a
/// full show when they land on top of one another.
const BLASTS_PER_FRAME: usize = 3;
const SHOCKWAVE_SECONDS: f32 = 0.4;
const BLAST_LIGHT_SECONDS: f32 = 0.5;

/// A ring of pressure racing out along the floor.
#[derive(Component)]
struct Shockwave {
    age: f32,
    reach: f32,
    material: Handle<StandardMaterial>,
}

/// The instant of light from a blast, dying away.
#[derive(Component)]
struct BlastLight {
    age: f32,
    peak: f32,
}

/// The floor under `point`: the highest walkable surface at or below it.
fn floor_below(areas: Option<&crate::lab::WalkableAreas>, point: Vec3) -> f32 {
    areas
        .and_then(|areas| {
            areas
                .regions()
                .iter()
                .filter(|region| {
                    point.x >= region.bounds.min_x
                        && point.x <= region.bounds.max_x
                        && point.z >= region.bounds.min_z
                        && point.z <= region.bounds.max_z
                })
                .map(|region| region.floor_at(point))
                .filter(|height| *height <= point.y + 0.05)
                .max_by(f32::total_cmp)
        })
        .unwrap_or(0.0)
}

/// Draws every blast, scaled by its power: a white flash and a light, a
/// fireball, a smoke column, sparks and spinning debris, a shockwave ring on
/// the floor. Cleanable burn residue is created by the authority separately.
/// Presentation only; damage and knockback are the authority's business
/// (`hazards::spawn_hazards`).
fn present_blasts(
    mut commands: Commands,
    assets: Res<ParticleAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut cues: MessageReader<crate::stagecraft::BlastCue>,
) {
    // Extra blasts in the same frame are dropped, not deferred: they land on
    // top of the ones already being drawn.
    let cues: Vec<_> = cues.read().cloned().collect();
    for cue in cues.iter().take(BLASTS_PER_FRAME) {
        if !cue.position.is_finite() || !cue.power.is_finite() || cue.power <= 0.0 {
            continue;
        }
        let at = cue.position;
        let k = cue.power.sqrt().clamp(0.4, 3.0);
        let reach = chem_sim::body::blast_radius(cue.power).clamp(0.5, 8.0);
        let mut show =
            |profile: ParticleProfile, count: f32, outward: f32, upward: f32, gravity: f32| {
                burst(
                    &mut commands,
                    &assets,
                    &mut materials,
                    at,
                    profile,
                    count.round().max(1.0) as usize,
                    outward,
                    upward,
                    gravity,
                );
            };
        // Flash.
        show(
            burst_profile(
                ParticleMotion::Spark,
                Color::WHITE,
                Color::srgb(1.0, 0.85, 0.5),
                0.35 * k,
                0.18,
                6.0,
                0.0,
            ),
            2.0,
            0.0,
            0.0,
            0.0,
        );
        // Fireball, white-hot to a dull red as it rolls out and up.
        show(
            burst_profile(
                ParticleMotion::Flame,
                Color::srgb(1.0, 0.95, 0.75),
                Color::srgb(0.7, 0.12, 0.02),
                0.22 * k,
                0.55,
                4.0,
                0.15 * k,
            ),
            10.0 * k,
            2.2 * k,
            1.2 * k,
            0.0,
        );
        // Smoke column, black to grey, lingering.
        show(
            burst_profile(
                ParticleMotion::Wisp,
                Color::srgb(0.12, 0.11, 0.10),
                Color::srgb(0.38, 0.37, 0.36),
                0.35 * k,
                3.2,
                0.0,
                0.3 * k,
            ),
            8.0 * k,
            0.9 * k,
            1.1,
            0.0,
        );
        // Sparks thrown wide and falling.
        show(
            burst_profile(
                ParticleMotion::Spark,
                Color::srgb(1.0, 0.85, 0.45),
                Color::srgb(1.0, 0.2, 0.03),
                0.02,
                1.1,
                4.0,
                0.1,
            ),
            20.0 * k,
            5.0 * k,
            3.0 * k,
            7.0,
        );
        // Spinning shards of glass and casing.
        show(
            burst_profile(
                ParticleMotion::Frost,
                Color::srgb(0.30, 0.30, 0.32),
                Color::srgb(0.20, 0.20, 0.21),
                0.035,
                1.4,
                0.0,
                0.1,
            ),
            10.0 * k,
            3.5 * k,
            3.0 * k,
            9.0,
        );

        let floor = floor_below(areas.as_deref(), at);
        let ring = materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 0.82, 0.55, 0.8),
            alpha_mode: AlphaMode::Add,
            unlit: true,
            ..default()
        });
        commands.spawn((
            Mesh3d(assets.shockwave.clone()),
            MeshMaterial3d(ring.clone()),
            Transform::from_xyz(at.x, floor + 0.05, at.z).with_scale(Vec3::new(0.2, 0.3, 0.2)),
            Visibility::default(),
            FxOnly,
            Shockwave {
                age: 0.0,
                reach,
                material: ring,
            },
            crate::until_we_leave_the_lab(),
        ));
        let peak = 500_000.0 * k;
        commands.spawn((
            PointLight {
                color: Color::srgb(1.0, 0.75, 0.45),
                intensity: peak,
                range: reach * 2.5,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_translation(at),
            BlastLight { age: 0.0, peak },
            crate::until_we_leave_the_lab(),
        ));
    }
}

fn fade_blast_effects(
    mut commands: Commands,
    time: Res<Time>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut rings: Query<(Entity, &mut Transform, &mut Shockwave)>,
    mut lights: Query<(Entity, &mut PointLight, &mut BlastLight)>,
) {
    let dt = time.delta_secs();
    for (entity, mut transform, mut ring) in &mut rings {
        ring.age += dt;
        let t = ring.age / SHOCKWAVE_SECONDS;
        if t >= 1.0 {
            commands.entity(entity).despawn();
            continue;
        }
        // Fast out, easing as it spreads.
        let spread = 0.2 + ring.reach * (1.0 - (1.0 - t).powi(2));
        transform.scale = Vec3::new(spread, 0.3, spread);
        if let Some(mut material) = materials.get_mut(&ring.material) {
            material.base_color.set_alpha(0.8 * (1.0 - t));
        }
    }
    for (entity, mut light, mut blast) in &mut lights {
        blast.age += dt;
        let t = blast.age / BLAST_LIGHT_SECONDS;
        if t >= 1.0 {
            commands.entity(entity).despawn();
            continue;
        }
        light.intensity = blast.peak * (1.0 - t).powi(3);
    }
}

#[allow(clippy::type_complexity)]
fn animate_particles(
    mut commands: Commands,
    time: Res<Time>,
    cameras: Query<&GlobalTransform, With<crate::player::PlayerCamera>>,
    parents: Query<&GlobalTransform, With<ChemicalParticleEmitter>>,
    mut particles: Query<(
        Entity,
        &mut Transform,
        &mut ChemicalParticle,
        &mut MeshMaterial3d<StandardMaterial>,
        Option<&ChildOf>,
    )>,
) {
    let dt = time.delta_secs().min(0.1);
    let facing = cameras
        .iter()
        .next()
        .map_or(Quat::IDENTITY, |camera| camera.compute_transform().rotation);
    for (entity, mut transform, mut particle, mut material, parent) in &mut particles {
        particle.age += dt;
        if particle.age >= particle.lifetime {
            commands.entity(entity).despawn();
            continue;
        }

        let gravity = particle.gravity;
        particle.velocity.y -= gravity * dt;
        transform.translation += particle.velocity * dt;
        let wave = (particle.phase + particle.age * particle.drift).sin();
        match particle.motion {
            ParticleMotion::Bubble => {
                transform.translation.x += wave * 0.045 * dt;
                transform.translation.z += wave.cos() * 0.032 * dt;
            }
            ParticleMotion::Wisp => {
                transform.translation.x += wave * 0.095 * dt;
                transform.translation.z += (particle.phase + particle.age * 1.3).cos() * 0.075 * dt;
            }
            ParticleMotion::Flame => {
                transform.translation.x += wave * 0.065 * dt;
            }
            ParticleMotion::Frost => {
                transform.translation.x += wave * 0.035 * dt;
            }
            ParticleMotion::Orbit => {
                let turn = particle.drift.signum() * 1.8 * dt;
                let (sin, cos) = turn.sin_cos();
                let x = transform.translation.x;
                let z = transform.translation.z;
                transform.translation.x = x * cos - z * sin;
                transform.translation.z = x * sin + z * cos;
                transform.translation.y += wave * 0.025 * dt;
            }
            ParticleMotion::Fall => {
                transform.translation.x += wave * 0.025 * dt;
            }
            ParticleMotion::Arc => {
                // Current does not drift; it snaps.
                transform.translation.y += wave * 0.4 * dt;
                particle.roll = particle.phase + particle.age * 40.0;
            }
            ParticleMotion::Spark => {}
        }

        let life = particle.age / particle.lifetime;
        let stage = ((life * 3.0) as usize).min(2);
        if stage != particle.stage {
            particle.stage = stage;
            material.0 = particle.materials[stage].clone();
        }
        let appear = (life / 0.12).clamp(0.0, 1.0);
        let disappear = ((1.0 - life) / 0.30).clamp(0.0, 1.0);
        let growth = match particle.motion {
            ParticleMotion::Flame => 1.25 - life * 0.75,
            ParticleMotion::Wisp => 0.7 + life * 1.3,
            ParticleMotion::Spark => 1.0 - life * 0.6,
            _ => 1.0,
        };
        transform.scale = particle.base_scale * appear.min(disappear) * growth;

        // Face the camera, whatever the parent is doing.
        let spin = particle.spin;
        particle.roll += spin * dt;
        let parent_rotation = parent
            .and_then(|parent| parents.get(parent.parent()).ok())
            .map_or(Quat::IDENTITY, |global| global.compute_transform().rotation);
        transform.rotation =
            parent_rotation.inverse() * facing * Quat::from_rotation_z(particle.roll);
    }
}

fn clean_removed_emitter_materials(
    mut removed: RemovedComponents<ChemicalParticleEmitter>,
    mut registry: ResMut<ParticleMaterials>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for entity in removed.read() {
        if let Some(handles) = registry.0.remove(&entity) {
            for handle in handles {
                materials.remove(handle.id());
            }
        }
    }
}

fn clear_particle_materials(
    mut registry: ResMut<ParticleMaterials>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (_, handles) in registry.0.drain() {
        for handle in handles {
            materials.remove(handle.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chem_sim::Units;

    fn chemistry() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .expect("chemistry data should load"),
        )
    }

    fn solution(db: &ChemDb, reagent: &str) -> Solution {
        let id = db.reagent(reagent);
        let mut solution = Solution::unbounded();
        let _ = solution.add_profiled(id, Units::whole(10), 1.0, db.reagents.get(id).ph);
        solution
    }

    #[test]
    fn chemical_families_do_not_all_collapse_to_one_ground_effect() {
        assert_eq!(family_motion(ChemFamily::Metal), ParticleMotion::Spark);
        assert_eq!(family_motion(ChemFamily::GasNonmetal), ParticleMotion::Wisp);
        assert_eq!(
            family_motion(ChemFamily::Radioactive),
            ParticleMotion::Orbit
        );
        assert_eq!(family_motion(ChemFamily::Organic), ParticleMotion::Bubble);
    }

    #[test]
    fn every_status_selects_a_visible_body_particle_language() {
        for kind in StatusKind::ALL {
            let motion = status_motion(kind);
            assert!(
                matches!(
                    motion,
                    ParticleMotion::Bubble
                        | ParticleMotion::Wisp
                        | ParticleMotion::Spark
                        | ParticleMotion::Flame
                        | ParticleMotion::Frost
                        | ParticleMotion::Orbit
                        | ParticleMotion::Fall
                ),
                "{} has no particle motion",
                kind.label()
            );
            assert!(
                status_priority(kind) > 0,
                "{} has no priority",
                kind.label()
            );
        }
    }

    #[test]
    fn dangerous_body_states_win_over_mood_states() {
        assert!(status_priority(StatusKind::Burning) > status_priority(StatusKind::Happiness));
        assert!(status_priority(StatusKind::Choking) > status_priority(StatusKind::Euphoric));
        assert_eq!(status_motion(StatusKind::Burning), ParticleMotion::Flame);
        assert_eq!(status_motion(StatusKind::Chilled), ParticleMotion::Frost);
    }

    #[test]
    fn color_blending_preserves_chemical_identity() {
        let chemical = Color::srgb(0.1, 0.8, 0.2);
        let status = Color::srgb(0.9, 0.1, 0.8);
        let mixed = blend(chemical, status, 0.38).to_srgba();
        assert!(
            mixed.green > mixed.red,
            "the chemical's green should remain dominant"
        );
        assert!(
            mixed.blue > chemical.to_srgba().blue,
            "the status still contributes"
        );
    }

    #[test]
    fn every_catalog_reagent_can_drive_a_ground_profile() {
        let db = chemistry();
        for reagent in db.reagents.iter() {
            let puddle = ChemicalPuddle::from_solution(solution(&db, &reagent.key), None);
            let profile = puddle_profile(&puddle, &db)
                .unwrap_or_else(|| panic!("{} produced no ground particles", reagent.name));
            assert!(
                profile.rate > 0.0,
                "{} has a zero emission rate",
                reagent.name
            );
            assert!(
                profile.lifetime > 0.0 && profile.size > 0.0,
                "{} produced a non-visible particle",
                reagent.name
            );
        }
    }

    #[test]
    fn live_puddle_hazards_override_the_reagent_family() {
        let db = chemistry();
        let mut puddle = ChemicalPuddle::from_solution(solution(&db, "water"), None);
        assert_eq!(
            puddle_profile(&puddle, &db).unwrap().motion,
            ParticleMotion::Bubble
        );

        puddle.chill_intensity = 1.0;
        assert_eq!(
            puddle_profile(&puddle, &db).unwrap().motion,
            ParticleMotion::Frost
        );

        puddle.ignited = true;
        assert_eq!(
            puddle_profile(&puddle, &db).unwrap().motion,
            ParticleMotion::Flame,
            "visible fire must outrank the underlying cold/chemical family"
        );
    }

    #[test]
    fn hazards_layer_over_the_spill_and_fires_scale_with_heat() {
        let db = chemistry();
        let mut thermite = ChemicalPuddle::from_solution(solution(&db, "thermite"), None);
        let cold = puddle_layers(&thermite, &db).len();
        thermite.solution.temperature.0 = 700.0;
        assert!(
            puddle_layers(&thermite, &db).len() > cold,
            "heating shows before ignition"
        );
        thermite.ignited = true;
        thermite.ignition_intensity = 0.75;
        let small = puddle_layers(&thermite, &db);
        thermite.ignition_intensity = 3.0;
        let fierce = puddle_layers(&thermite, &db);
        assert!(fierce.len() > small.len(), "a hot fire throws sparks");
        assert!(fierce[0].rate > small[0].rate);

        let teslium = ChemicalPuddle::from_solution(solution(&db, "teslium"), None);
        assert!(puddle_layers(&teslium, &db)
            .iter()
            .any(|layer| layer.motion == ParticleMotion::Arc));
    }

    #[test]
    fn every_sprite_is_a_soft_shape_not_a_square() {
        for sprite in Sprite::ALL {
            for (u, v) in [(-0.99, -0.99), (0.99, -0.99), (-0.99, 0.99), (0.99, 0.99)] {
                assert!(
                    sprite_alpha(sprite, u, v) < 0.05,
                    "{sprite:?} fills its corner"
                );
            }
            let peak = (0..41)
                .flat_map(|x| (0..41).map(move |y| (x as f32 / 20.0 - 1.0, y as f32 / 20.0 - 1.0)))
                .map(|(u, v)| sprite_alpha(sprite, u, v))
                .fold(0.0f32, f32::max);
            assert!(peak > 0.8, "{sprite:?} is too faint to see");
        }
        assert!(
            sprite_alpha(Sprite::Ring, 0.72, 0.0) > sprite_alpha(Sprite::Ring, 0.0, 0.0),
            "a bubble is a rim, not a disc"
        );
        assert!(
            sprite_alpha(Sprite::Flame, 0.0, -0.5) > sprite_alpha(Sprite::Flame, 0.0, 0.9),
            "a flame is broad at its base and thin at its tip"
        );
    }

    #[test]
    fn a_flame_cools_and_fades_as_it_ages() {
        let db = chemistry();
        let mut fire = ChemicalPuddle::from_solution(solution(&db, "oil"), None);
        fire.ignited = true;
        fire.ignition_intensity = 2.0;
        let core = puddle_layers(&fire, &db)[0];
        let sprite = Handle::default();
        let young = stage_material(&core, &sprite, 0).base_color.to_linear();
        let old = stage_material(&core, &sprite, 2).base_color.to_linear();
        assert!(old.alpha < young.alpha);
        assert!(old.green < young.green, "white-hot fades toward orange");
        assert_eq!(stage_material(&core, &sprite, 0).alpha_mode, AlphaMode::Add);
    }

    #[test]
    fn detail_thins_with_distance() {
        assert_eq!(lod(LOD_NEAR * 0.5), 1.0);
        let mid = lod((LOD_NEAR + LOD_FAR) * 0.5);
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(lod(LOD_FAR + 5.0), 0.0);
    }

    #[test]
    fn ignition_flares_when_a_spill_catches_fire() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Time>()
            .init_resource::<ParticleAssets>()
            .insert_resource(chemistry())
            .add_systems(Update, spawn_bursts);
        let db = chemistry();
        let mut fire = ChemicalPuddle::from_solution(solution(&db, "oil"), None);
        fire.ignited = true;
        let spill = app.world_mut().spawn((fire, Transform::default())).id();

        app.update();
        let flare = app
            .world_mut()
            .query::<&ChemicalParticle>()
            .iter(app.world())
            .count();
        assert!(flare > 0, "catching fire throws a flare");

        app.world_mut().despawn(spill);
    }

    #[test]
    fn a_blast_shows_and_then_clears_away() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Time>()
            .init_resource::<ParticleAssets>()
            .add_message::<crate::stagecraft::BlastCue>()
            .add_systems(
                Update,
                (present_blasts, animate_particles, fade_blast_effects).chain(),
            );
        for _ in 0..10 {
            app.world_mut().write_message(crate::stagecraft::BlastCue {
                position: Vec3::new(0.0, 0.5, 0.0),
                power: 3.0,
            });
        }
        app.update();
        let count = |app: &mut App| {
            (
                app.world_mut()
                    .query::<&ChemicalParticle>()
                    .iter(app.world())
                    .count(),
                app.world_mut()
                    .query::<&Shockwave>()
                    .iter(app.world())
                    .count(),
                app.world_mut()
                    .query::<&BlastLight>()
                    .iter(app.world())
                    .count(),
            )
        };
        let (particles, rings, lights) = count(&mut app);
        assert!(particles > 0);
        assert_eq!((rings, lights), (3, 3), "capped at three blasts a frame");

        // Particle animation caps its step at 0.1s, so walk the clock.
        for _ in 0..60 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            app.update();
        }
        let (particles, rings, lights) = count(&mut app);
        assert_eq!((particles, rings, lights), (0, 0, 0));
    }

    #[test]
    fn bloodstream_color_survives_status_semantics() {
        let db = chemistry();
        let mut blood = ChemBloodstream::default();
        blood.blood = solution(&db, "uranium");
        blood.add_status(StatusKind::Irradiated, 5.0, 1.0);

        let profile = body_profile(&blood, None, &db).expect("active uranium should emit");
        assert_eq!(profile.motion, ParticleMotion::Orbit);
        let color = profile.color.to_srgba();
        assert!(
            color.green > color.red && color.green > color.blue,
            "uranium's green identity should survive the irradiated status tint"
        );
    }

    #[test]
    fn body_emitter_completes_visibility_without_moving_the_replicated_root() {
        let mut app = App::new();
        app.init_resource::<Assets<StandardMaterial>>()
            .init_resource::<ParticleMaterials>()
            .add_systems(Update, ensure_body_emitters);

        let original = Transform::from_xyz(4.0, 0.93, -2.0);
        let body = app
            .world_mut()
            .spawn((Bloodstream::default(), original))
            .id();
        app.update();

        assert_eq!(
            *app.world().get::<Transform>(body).unwrap(),
            original,
            "presentation must not move the replicated body root"
        );
        assert_eq!(
            app.world().get::<Visibility>(body),
            Some(&Visibility::Inherited),
            "a visible child requires visibility on every ancestor"
        );
        assert!(
            app.world()
                .get::<Children>(body)
                .is_some_and(|children| children
                    .iter()
                    .any(|child| app.world().get::<ChemicalParticleEmitter>(child).is_some())),
            "the completed root should receive exactly the intended presentation child"
        );
    }
}
