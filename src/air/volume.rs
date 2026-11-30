//! Draws the smoke, and the scrubber grilles that clear it.
//!
//! Each deck gets one box over the smoke on it, drawn with a raymarching
//! material (`smoke_volume.wgsl`). The material reads a texture of the deck's
//! grid: colour is the concentration-weighted colour of the plumes in a cell,
//! alpha how thick they are. The shader stops each ray at the depth prepass
//! (SSAO already forces one on the player camera), so walls hide the smoke
//! behind them, and draws the smoke as a layer under the ceiling that banks down
//! toward the floor as it thickens.
//!
//! Every peer runs its own air (see `air`), so this is pure presentation.

use bevy::asset::{embedded_asset, RenderAssetUsages};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, CompareFunction, Extent3d, Face, RenderPipelineDescriptor, ShaderType,
    SpecializedMeshPipelineError, TextureDimension, TextureFormat,
};
use bevy::shader::ShaderRef;

use super::{AirSim, AirTuning, SCRUBBER_PREFIX};
use crate::chem_data::ChemDb;
use crate::hazards::{SmokeCloud, SmokeKind, SmokePayload, SmokeVisual};
use crate::lab::CrisisSpots;
use crate::AppState;

/// How often the field texture is rebuilt. Smoke moves slowly; the shader's
/// own noise keeps it alive between rebuilds.
const REFRESH_SECONDS: f32 = 0.1;
/// Side of the tiling noise texture.
const NOISE_SIZE: u32 = 32;
/// The colour of smoke that carries no chemistry.
const PLAIN_SMOKE: [f32; 3] = [0.62, 0.62, 0.64];
/// The supply vent's housing, which scrubbers share.
const GRILLE_MODEL: &str = "3dassets/glb/ai_vent_wall.glb";

pub(super) fn register(app: &mut App) {
    embedded_asset!(app, "smoke_volume.wgsl");
    app.add_plugins(MaterialPlugin::<SmokeMaterial>::default())
        .add_systems(
            Update,
            (set_up_volumes, dress_scrubbers, draw_smoke)
                .chain()
                .after(super::step_air)
                .run_if(resource_exists::<AirSim>)
                .run_if(in_state(AppState::Playing)),
        );
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct SmokeMaterial {
    #[uniform(0)]
    params: SmokeParams,
    #[texture(1)]
    #[sampler(2)]
    field: Handle<Image>,
    #[texture(3, dimension = "3d")]
    #[sampler(4)]
    noise: Handle<Image>,
}

#[derive(ShaderType, Clone, Copy, Debug, Default)]
struct SmokeParams {
    /// World x, z of the field texture's corner, and its size in metres.
    field: Vec4,
    /// Floor, ceiling, and units/m² that render fully thick.
    deck: Vec4,
    box_min: Vec4,
    box_max: Vec4,
}

impl Material for SmokeMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://chemgame/air/smoke_volume.wgsl".into())
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    /// Draws the box's back faces, so it still renders with the camera inside.
    /// No depth test: the back faces sit behind walls and on the floor, where
    /// the test culled or z-fought them. The shader clips each ray at the
    /// depth prepass instead.
    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = Some(Face::Front);
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_compare = Some(CompareFunction::Always);
            depth.depth_write_enabled = Some(false);
        }
        Ok(())
    }
}

/// One deck's smoke box.
#[derive(Component)]
struct SmokeVolume {
    deck: usize,
    field: Handle<Image>,
    material: Handle<SmokeMaterial>,
    /// Cells last painted, so the next paint can clear them.
    painted: Option<air_sim::Rect>,
}

/// Marks a scrubber's grille.
#[derive(Component)]
struct ScrubberGrille;

/// (Re)builds the per-deck boxes whenever the air is (re)built.
fn set_up_volumes(
    mut commands: Commands,
    sim: Res<AirSim>,
    tuning: Res<AirTuning>,
    existing: Query<Entity, With<SmokeVolume>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<SmokeMaterial>>,
) {
    if !sim.is_added() {
        return;
    }
    for entity in &existing {
        commands.entity(entity).despawn();
    }
    let cube = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let noise = images.add(noise_image());
    let cell = sim.air.params().cell;
    for (deck, layer) in sim.air.layers().iter().enumerate() {
        let spec = layer.spec();
        let mut field = Image::new_fill(
            Extent3d {
                width: spec.width as u32,
                height: spec.height as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::all(),
        );
        field.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::ClampToEdge,
            address_mode_v: ImageAddressMode::ClampToEdge,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        let field = images.add(field);
        let material = materials.add(SmokeMaterial {
            params: SmokeParams {
                field: Vec4::new(
                    spec.origin[0],
                    spec.origin[1],
                    spec.width as f32 * cell,
                    spec.height as f32 * cell,
                ),
                deck: Vec4::new(spec.floor, spec.ceiling, tuning.smoke.full_density, 0.0),
                ..default()
            },
            field: field.clone(),
            noise: noise.clone(),
        });
        commands.spawn((
            Name::new("smoke volume"),
            Mesh3d(cube.clone()),
            MeshMaterial3d(material.clone()),
            Transform::default(),
            Visibility::Hidden,
            SmokeVisual,
            SmokeVolume {
                deck,
                field,
                material,
                painted: None,
            },
            crate::until_we_leave_the_lab(),
        ));
    }
}

/// Puts the supply vent's housing on every scrubber in a wall. The fume hood
/// already looks like what it is.
fn dress_scrubbers(
    mut commands: Commands,
    sim: Res<AirSim>,
    spots: Res<CrisisSpots>,
    assets: Res<AssetServer>,
    existing: Query<(), With<ScrubberGrille>>,
) {
    if !sim.is_added() || !existing.is_empty() {
        return;
    }
    let model = assets.load(GltfAssetLabel::Scene(0).from_asset(GRILLE_MODEL));
    for (id, at) in spots.with_prefix(SCRUBBER_PREFIX) {
        if id.ends_with("_hood") {
            continue;
        }
        commands.spawn((
            Name::new(format!("scrubber {id}")),
            ScrubberGrille,
            at,
            Visibility::default(),
            crate::until_we_leave_the_lab(),
            children![(WorldAssetRoot(model.clone()), Transform::default())],
        ));
    }
}

/// Paints each deck's field texture from the plumes on it and fits its box
/// around them.
#[allow(clippy::too_many_arguments)]
fn draw_smoke(
    time: Res<Time>,
    mut since: Local<f32>,
    sim: Res<AirSim>,
    db: Option<Res<ChemDb>>,
    clouds: Query<(Entity, &SmokeCloud, &SmokePayload)>,
    mut volumes: Query<(&mut SmokeVolume, &mut Transform, &mut Visibility)>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<SmokeMaterial>>,
    mut weights: Local<Vec<[f32; 4]>>,
) {
    *since += time.delta_secs();
    if *since < REFRESH_SECONDS {
        return;
    }
    *since = 0.0;
    let air = &sim.air;
    let cell = air.params().cell;
    let cell_area = cell * cell;
    let plumes: Vec<_> = clouds
        .iter()
        .filter_map(|(entity, cloud, payload)| {
            let id = sim.plume_of(entity)?;
            let colour = match (cloud.kind, &db) {
                (SmokeKind::Haze { tint, .. }, _) => tint,
                (_, Some(db)) if !payload.0.is_empty() => payload.0.color(&db.reagents),
                _ => PLAIN_SMOKE,
            };
            Some((id, colour))
        })
        .collect();

    for (mut volume, mut transform, mut visibility) in &mut volumes {
        let layer = &air.layers()[volume.deck];
        let spec = layer.spec();
        let width = spec.width;
        let bbox = air
            .layer_bbox(volume.deck)
            .map(|b| b.grow(1, width, spec.height));
        let (Some(mut image), Some(mut material)) = (
            images.get_mut(&volume.field),
            materials.get_mut(&volume.material),
        ) else {
            continue;
        };
        let Some(data) = image.data.as_mut() else {
            continue;
        };

        // Clear what was painted last time.
        if let Some(old) = volume.painted {
            for y in old.y0..old.y1 {
                data[(y * width + old.x0) * 4..(y * width + old.x1) * 4].fill(0);
            }
        }
        volume.painted = bbox;
        let Some(bbox) = bbox else {
            *visibility = Visibility::Hidden;
            continue;
        };

        // Sum each cell's smoke and colour over every plume on this deck.
        weights.clear();
        weights.resize(width * spec.height, [0.0; 4]);
        for &(id, [r, g, b]) in &plumes {
            let Some((amount, area)) = air.field(id, volume.deck) else {
                continue;
            };
            for y in area.y0..area.y1 {
                for x in area.x0..area.x1 {
                    let i = y * width + x;
                    let a = amount[i];
                    if a > 0.0 {
                        let w = &mut weights[i];
                        w[0] += a * r;
                        w[1] += a * g;
                        w[2] += a * b;
                        w[3] += a;
                    }
                }
            }
        }
        for y in bbox.y0..bbox.y1 {
            for x in bbox.x0..bbox.x1 {
                let i = y * width + x;
                let [r, g, b, total] = weights[i];
                if total <= 0.0 {
                    continue;
                }
                // Units per square metre, in the 0..=1 the shader expects.
                let thickness = total / cell_area;
                let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                data[i * 4..i * 4 + 4].copy_from_slice(&[
                    to_byte(r / total),
                    to_byte(g / total),
                    to_byte(b / total),
                    to_byte(thickness / material.params.deck.z),
                ]);
            }
        }

        let min = Vec3::new(
            spec.origin[0] + bbox.x0 as f32 * cell,
            spec.floor,
            spec.origin[1] + bbox.y0 as f32 * cell,
        );
        let max = Vec3::new(
            spec.origin[0] + bbox.x1 as f32 * cell,
            spec.ceiling,
            spec.origin[1] + bbox.y1 as f32 * cell,
        );
        material.params.box_min = min.extend(0.0);
        material.params.box_max = max.extend(0.0);
        *transform = Transform::from_translation((min + max) * 0.5).with_scale(max - min);
        *visibility = Visibility::Visible;
    }
}

/// A 32³ tiling value-noise texture, two octaves, for the smoke's wisps.
fn noise_image() -> Image {
    let n = NOISE_SIZE as usize;
    // Lattice values at a period of 8 and 16 cells, wrapped so it tiles.
    let lattice = |period: usize, seed: u32| -> Vec<f32> {
        (0..period * period * period)
            .map(|i| {
                let mut h = (i as u32).wrapping_mul(0x9E37_79B9) ^ seed;
                h ^= h >> 15;
                h = h.wrapping_mul(0x85EB_CA6B);
                h ^= h >> 13;
                (h & 0xFFFF) as f32 / 65535.0
            })
            .collect()
    };
    let sample = |values: &[f32], period: usize, x: usize, y: usize, z: usize| {
        let scale = period as f32 / n as f32;
        let (fx, fy, fz) = (x as f32 * scale, y as f32 * scale, z as f32 * scale);
        let (x0, y0, z0) = (fx as usize, fy as usize, fz as usize);
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        let (tx, ty, tz) = (
            smooth(fx - x0 as f32),
            smooth(fy - y0 as f32),
            smooth(fz - z0 as f32),
        );
        let at = |dx: usize, dy: usize, dz: usize| {
            let (x, y, z) = ((x0 + dx) % period, (y0 + dy) % period, (z0 + dz) % period);
            values[(z * period + y) * period + x]
        };
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let face = |dz| {
            lerp(
                lerp(at(0, 0, dz), at(1, 0, dz), tx),
                lerp(at(0, 1, dz), at(1, 1, dz), tx),
                ty,
            )
        };
        lerp(face(0), face(1), tz)
    };
    let coarse = lattice(4, 0x1234_5678);
    let fine = lattice(8, 0x9ABC_DEF0);
    let mut data = Vec::with_capacity(n * n * n);
    for z in 0..n {
        for y in 0..n {
            for x in 0..n {
                let v = 0.65 * sample(&coarse, 4, x, y, z) + 0.35 * sample(&fine, 8, x, y, z);
                data.push((v * 255.0) as u8);
            }
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: NOISE_SIZE,
            height: NOISE_SIZE,
            depth_or_array_layers: NOISE_SIZE,
        },
        TextureDimension::D3,
        data,
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}
