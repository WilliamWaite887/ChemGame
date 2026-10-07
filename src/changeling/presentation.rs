//! Authored local children, driven only by the public form and tissue state.
use super::{ChangelingForm, ChangelingTissue, ContainmentCase, TissueScrap, TissueState};
use crate::{body::Body, character_animation::actor_socket};
use bevy::{gltf::GltfAssetLabel, prelude::*};

pub(super) const MODELS: [&str; 7] = [
    "changeling_limb",
    "changeling_tissue_live",
    "changeling_tissue_stiff",
    "changeling_tissue_split",
    "changeling_tissue_ruptured",
    "changeling_scrap",
    "changeling_case",
];

#[derive(Resource)]
pub(super) struct Visuals([Handle<WorldAsset>; 7]);

pub(super) fn load(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(Visuals(MODELS.map(|name| {
        assets.load(GltfAssetLabel::Scene(0).from_asset(format!("3dassets/glb/{name}.glb")))
    })));
}

#[derive(Component)]
pub(super) struct Limb {
    owner: Entity,
    extension: f32,
    pitch: f32,
}
#[derive(Component)]
pub(super) struct TissueModel {
    index: usize,
}
#[derive(Component)]
pub(super) struct ItemDressed;

fn tissue_model(tissue: &ChangelingTissue) -> usize {
    match tissue.state {
        TissueState::Live => 1,
        TissueState::Stiff if tissue.rupture > 0 => 3,
        TissueState::Stiff => 2,
        TissueState::Ruptured => 4,
    }
}

/// Retry until assets/public components are available, including on guests.
pub(super) fn dress(
    mut commands: Commands,
    assets: Option<Res<Visuals>>,
    forms: Query<(Entity, &ChangelingForm)>,
    limbs: Query<(Entity, &Limb)>,
    tissue: Query<(Entity, &ChangelingTissue)>,
    children: Query<&Children>,
    mut models: Query<(&mut TissueModel, &mut WorldAssetRoot)>,
    crew_bodies: Query<&crate::crew::CrewBody>,
    cases: Query<Entity, (With<ContainmentCase>, Without<ItemDressed>)>,
    scraps: Query<Entity, (With<TissueScrap>, Without<ItemDressed>)>,
) {
    let Some(assets) = assets else { return };
    for (owner, form) in &forms {
        // The new species body already contains its animated striking limb.
        // Retain the socket-driven legacy limb for players and older outfits.
        if children.get(owner).is_ok_and(|children| {
            children
                .iter()
                .any(|child| crew_bodies.get(child).is_ok_and(|body| body.prototype))
        }) {
            for (entity, limb) in &limbs {
                if limb.owner == owner {
                    commands.entity(entity).despawn();
                }
            }
            continue;
        }
        if !(form.changing || form.revealed) || limbs.iter().any(|(_, limb)| limb.owner == owner) {
            continue;
        }
        commands.spawn((
            Name::new("Unfolding Changeling limb"),
            Limb {
                owner,
                extension: 0.02,
                pitch: -0.3,
            },
            WorldAssetRoot(assets.0[0].clone()),
            Transform::from_xyz(0.32, 0.45, 0.0).with_scale(Vec3::splat(0.02)),
            Visibility::Inherited,
            ChildOf(owner),
        ));
    }
    for (entity, knot) in &tissue {
        let index = tissue_model(knot);
        let mut found = false;
        if let Ok(children) = children.get(entity) {
            for child in children.iter() {
                if let Ok((mut model, mut scene)) = models.get_mut(child) {
                    found = true;
                    if model.index != index {
                        model.index = index;
                        scene.0 = assets.0[index].clone();
                    }
                }
            }
        }
        if !found {
            commands.entity(entity).insert_if_new(Visibility::Inherited);
            commands.spawn((
                Name::new("Exposed Changeling tissue"),
                TissueModel { index },
                WorldAssetRoot(assets.0[index].clone()),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(entity),
            ));
        }
    }
    for (entities, index, label) in [(&cases, 6, "Containment case")] {
        for entity in entities {
            commands.entity(entity).insert((
                ItemDressed,
                crate::interaction::Interactable::new(label),
                Visibility::Inherited,
            ));
            commands.spawn((
                crate::containers::ContainerVisual(entity),
                WorldAssetRoot(assets.0[index].clone()),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(entity),
            ));
        }
    }
    for entity in &scraps {
        commands.entity(entity).insert(ItemDressed);
        commands.spawn((
            WorldAssetRoot(assets.0[5].clone()),
            Transform::default(),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
}

pub(super) fn animate(
    mut commands: Commands,
    time: Res<Time>,
    children: Query<&Children>,
    nodes: Query<
        (&Transform, Option<&Name>, Option<&ChildOf>),
        (Without<Limb>, Without<TissueModel>),
    >,
    forms: Query<(Entity, &ChangelingForm, Option<&Body>)>,
    tissues: Query<&ChangelingTissue>,
    mut limbs: Query<(Entity, &mut Limb, &mut Transform, &mut Visibility), Without<TissueModel>>,
    mut knots: Query<(&ChildOf, &mut Transform), (With<TissueModel>, Without<Limb>)>,
) {
    let blend = 1.0 - (-time.delta_secs() * 10.0).exp();
    for (entity, mut limb, mut at, mut visible) in &mut limbs {
        let Ok((_, form, body)) = forms.get(limb.owner) else {
            commands.entity(entity).despawn();
            continue;
        };
        if !(form.changing || form.revealed) {
            *visible = Visibility::Hidden;
            limb.extension = 0.02;
            limb.pitch = -0.3;
            continue;
        }
        *visible = Visibility::Inherited;
        let down = body.is_some_and(|body| body.0.collapsed);
        let length = if down {
            0.55
        } else if form.revealed {
            0.95
        } else {
            0.45
        };
        let pitch = if down {
            0.8
        } else if form.winding {
            2.2
        } else {
            -0.5
        };
        limb.extension += (length - limb.extension) * blend;
        limb.pitch += (pitch - limb.pitch) * blend;
        let shoulder = actor_socket(limb.owner, "upper_arm.R", &children, &nodes);
        let chest = actor_socket(limb.owner, "chest", &children, &nodes);
        at.translation = shoulder.map_or(Vec3::new(0.32, 0.45, 0.0), |s| s.translation);
        at.rotation =
            chest.map_or(Quat::IDENTITY, |s| s.rotation) * Quat::from_rotation_x(limb.pitch);
        let worn = body.map_or(0.0, |b| {
            (b.0.damage.total().as_f32() / chem_sim::COLLAPSE.as_f32()).clamp(0.0, 1.0)
        });
        at.scale = Vec3::new(1.0 - worn * 0.12, limb.extension, 1.0);
    }
    for (parent, mut at) in &mut knots {
        let Ok(knot) = tissues.get(parent.parent()) else {
            continue;
        };
        // Keep the visible knot on the animated chest, including a fallen body.
        // Its replicated interaction root stays where the simulation put it.
        if let Some((actor, _, _)) = forms.iter().next() {
            if let (Some(chest), Ok((actor_at, ..)), Ok((knot_at, ..))) = (
                actor_socket(actor, "chest", &children, &nodes),
                nodes.get(actor),
                nodes.get(parent.parent()),
            ) {
                let relative =
                    knot_at.to_matrix().inverse() * actor_at.to_matrix() * chest.to_matrix();
                let pose = Transform::from_matrix(relative);
                at.translation = pose.translation + pose.rotation * Vec3::new(0.0, 0.04, 0.14);
                at.rotation = pose.rotation * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
            }
        }
        let pulse = if knot.state == TissueState::Live {
            1.0 + (time.elapsed_secs() * 4.8).sin().max(0.0).powi(3) * 0.10
        } else {
            1.0
        };
        at.scale = Vec3::new(pulse, 1.0 / pulse, pulse);
    }
}

#[cfg(debug_assertions)]
pub(crate) mod review;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replicated_tissue_updates_the_existing_scene_without_duplicate_children() {
        let mut app = App::new();
        app.insert_resource(Visuals(std::array::from_fn(|_| Handle::default())))
            .add_systems(Update, dress);
        let root = app
            .world_mut()
            .spawn((
                ChangelingTissue {
                    campaign: 1,
                    state: TissueState::Stiff,
                    rupture: 0,
                },
                Transform::default(),
            ))
            .id();
        app.update();
        let child = app.world().get::<Children>(root).unwrap()[0];
        assert_eq!(app.world().get::<TissueModel>(child).unwrap().index, 2);
        app.world_mut()
            .get_mut::<ChangelingTissue>(root)
            .unwrap()
            .rupture = 1;
        app.update();
        assert_eq!(app.world().get::<TissueModel>(child).unwrap().index, 3);
        app.world_mut()
            .get_mut::<ChangelingTissue>(root)
            .unwrap()
            .state = TissueState::Ruptured;
        app.update();
        app.update();
        assert_eq!(app.world().get::<TissueModel>(child).unwrap().index, 4);
        assert_eq!(app.world().get::<Children>(root).unwrap().len(), 1);
    }
    #[test]
    fn changeling_exports_are_self_contained_pack_required_scenes() {
        let manifest = include_str!("../../release/assets.ron");
        for name in MODELS {
            let path = format!("3dassets/glb/{name}.glb");
            let bytes = std::fs::read(format!("assets/{path}")).unwrap();
            let asset = gltf::Gltf::from_slice(&bytes).unwrap();
            assert!(asset.meshes().next().is_some(), "{name}");
            assert!(asset.blob.is_some());
            assert!(manifest.contains(&format!("\"{path}\"")));
        }
    }
}
