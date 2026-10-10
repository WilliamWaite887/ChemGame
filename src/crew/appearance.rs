//! NPC identity and local scene selection. Nothing here changes the actor root.
use super::{crew_visual_ancestor, CrewAppearance, CrewBody, CrewMember, CrewSurface};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrewSpecies {
    #[default]
    HumanMasculine,
    HumanFeminine,
    Brine,
    Veil,
    Cairn,
    Loop,
}

#[derive(Resource, Default)]
pub(crate) struct AppearanceRoster(pub(crate) HashMap<String, CrewAppearance>);

impl CrewAppearance {
    pub(crate) fn random() -> Self {
        // Humans remain the majority; the four alien silhouettes each appear
        // in the roster without changing authored names or jobs.
        let species = match rand::random_range(0..12) {
            0..=3 => CrewSpecies::HumanMasculine,
            4..=7 => CrewSpecies::HumanFeminine,
            8 => CrewSpecies::Brine,
            9 => CrewSpecies::Veil,
            10 => CrewSpecies::Cairn,
            _ => CrewSpecies::Loop,
        };
        Self {
            species,
            face_variant: rand::random_range(0..3),
            hair_style: rand::random_range(0..4),
            hair_color: rand::random_range(0..4),
            skin_tone: rand::random_range(0..4),
            mutation_seed: rand::random(),
        }
    }
}

pub(crate) fn visual_form(form: Option<&crate::changeling::ChangelingForm>, intensity: f32) -> u8 {
    if form.is_some_and(|form| form.changing || form.revealed) {
        1
    } else if intensity > 0.0 {
        1 + intensity.ceil().clamp(1.0, 3.0) as u8
    } else {
        0
    }
}

fn marker_index(name: &str, prefix: &str) -> Option<u8> {
    let value = name.strip_prefix(prefix)?;
    // Blender may suffix duplicate datablock names; only the numeric marker
    // before that suffix is meaningful. Mesh names have a nonnumeric prefix.
    value.split('.').next()?.parse().ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CultOutfit {
    Civilian = 0,
    Watching = 1,
    Silent = 2,
    Blooded = 3,
}

/// Only public Cult vestments affect clothing. The authority's hidden ledger
/// never enters presentation; the same replicated inputs dress every peer.
pub(crate) fn cult_outfit(
    cultist: Option<&crate::cult::Cultist>,
    vested: Option<&crate::allegiance::Vested>,
) -> CultOutfit {
    if let Some(cultist) = cultist {
        return match cultist.tier {
            crate::cult::CultistTier::Watching => CultOutfit::Watching,
            crate::cult::CultistTier::Silent => CultOutfit::Silent,
            crate::cult::CultistTier::Blooded => CultOutfit::Blooded,
        };
    }
    match vested.filter(|vested| vested.faction == crate::arc::AntagId::Cult) {
        Some(vested) => match vested.rung {
            crate::allegiance::Rung::Hidden => CultOutfit::Civilian,
            crate::allegiance::Rung::Open => CultOutfit::Silent,
            crate::allegiance::Rung::Bound => CultOutfit::Blooded,
        },
        None => CultOutfit::Civilian,
    }
}

pub(crate) fn configure_models(
    mut nodes: Query<(Entity, &Name, &mut Visibility), Without<CrewBody>>,
    mut roots: Query<&mut Visibility, With<CrewBody>>,
    parents: Query<&ChildOf>,
    visuals: Query<&CrewBody>,
    actors: Query<(
        Option<&crate::body::Bloodstream>,
        Option<&crate::changeling::ChangelingForm>,
        Option<&crate::cult::Cultist>,
        Option<&crate::allegiance::Vested>,
    )>,
) {
    for (entity, name, mut visibility) in &mut nodes {
        let form_marker = marker_index(name.as_str(), "NpcForm");
        let hair_marker = marker_index(name.as_str(), "NpcHair");
        let revealed_hair = marker_index(name.as_str(), "NpcRevealHair");
        let outfit_marker = marker_index(name.as_str(), "NpcCult");
        if form_marker.is_none()
            && hair_marker.is_none()
            && revealed_hair.is_none()
            && outfit_marker.is_none()
        {
            continue;
        }
        let Some(root) = crew_visual_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let Ok(visual) = visuals.get(root) else {
            continue;
        };
        if !visual.prototype {
            continue;
        }
        let (blood, form, cultist, vested) =
            actors.get(visual.crew).unwrap_or((None, None, None, None));
        let current = visual_form(
            form,
            blood.map_or(0.0, |blood| {
                blood.0.status(chem_sim::StatusKind::Mutating).intensity
            }),
        );
        let selected = if let Some(index) = outfit_marker {
            index == cult_outfit(cultist, vested) as u8
        } else if let Some(index) = form_marker {
            index == current
        } else if let Some(index) = hair_marker {
            current != 1 && index == visual.appearance.hair_style.min(3)
        } else {
            current == 1 && revealed_hair == Some(visual.appearance.hair_style.min(3))
        };
        let wanted = if selected {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != wanted {
            *visibility = wanted
        }
        // Keep the imported scene hidden until all alternate parts can be
        // selected together, avoiding a flash of overlapping bodies/hair.
        if let Ok(mut visibility) = roots.get_mut(root) {
            if *visibility != Visibility::Inherited {
                *visibility = Visibility::Inherited
            }
        }
    }
}

/// Recolor the existing uniform when a convert turns or is freed. The private
/// surface is retained, so chemistry tinting and active animations keep working.
pub(crate) fn refresh_uniforms(
    mut surfaces: Query<(&Name, &mut CrewSurface)>,
    actors: Query<(
        &CrewMember,
        &CrewAppearance,
        Option<&crate::cult::Cultist>,
        Option<&crate::allegiance::Vested>,
    )>,
) {
    for (name, mut surface) in &mut surfaces {
        if !surface.prototype || !name.as_str().starts_with("NpcUniform__") {
            continue;
        }
        let Ok((member, appearance, cultist, vested)) = actors.get(surface.crew) else {
            continue;
        };
        let wanted = part_color(
            name.as_str(),
            &member.role,
            appearance,
            cult_outfit(cultist, vested),
            surface.base_color,
        );
        if surface.base_color != wanted {
            surface.base_color = wanted;
        }
    }
}

pub(crate) fn part_color(
    name: &str,
    role: &str,
    appearance: &CrewAppearance,
    outfit: CultOutfit,
    fallback: Color,
) -> Color {
    if name.starts_with("NpcUniform__") {
        if outfit != CultOutfit::Civilian {
            return match outfit {
                CultOutfit::Watching => Color::srgb(0.22, 0.18, 0.20),
                CultOutfit::Silent => Color::srgb(0.11, 0.10, 0.14),
                CultOutfit::Blooded => Color::srgb(0.18, 0.055, 0.085),
                CultOutfit::Civilian => unreachable!(),
            };
        }
        let rgb = match role {
            "Bridge" => [0.67, 0.58, 0.86],
            "Service" => [0.86, 0.48, 0.72],
            "Medical" => [0.45, 0.76, 0.96],
            "Security" => [0.92, 0.34, 0.30],
            "Engineering" => [0.94, 0.72, 0.24],
            "Cargo" => [0.72, 0.52, 0.29],
            "Botany" => [0.63, 0.84, 0.48],
            _ => [0.62, 0.66, 0.72],
        };
        return Color::srgb(rgb[0], rgb[1], rgb[2]);
    }
    if name.starts_with("NpcHairMesh__") {
        let colors = [
            [0.12, 0.095, 0.085],
            [0.35, 0.22, 0.15],
            [0.55, 0.27, 0.16],
            [0.77, 0.79, 0.81],
        ];
        let rgb = colors[appearance.hair_color.min(3) as usize];
        return Color::srgb(rgb[0], rgb[1], rgb[2]);
    }
    if let Some(skin) = name.strip_prefix("NpcSkin") {
        let colors = [
            [0.81, 0.62, 0.46],
            [0.64, 0.43, 0.28],
            [0.38, 0.235, 0.17],
            [0.25, 0.15, 0.105],
        ];
        let mut rgb = colors[appearance.skin_tone.min(3) as usize];
        let severity = skin
            .chars()
            .next()
            .and_then(|c| c.to_digit(10))
            .unwrap_or(0)
            .min(3);
        let amount = [0.0, 0.28, 0.48, 0.68][severity as usize];
        for (channel, target) in rgb.iter_mut().zip([0.52, 0.28, 0.64]) {
            *channel += (target - *channel) * amount
        }
        return Color::srgb(rgb[0], rgb[1], rgb[2]);
    }
    fallback
}

#[cfg(test)]
#[path = "appearance_cult_tests.rs"]
mod cult_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn saved_identity_is_reused_when_a_named_npc_returns() {
        let mut world = World::new();
        world.init_resource::<AppearanceRoster>();
        let member = super::super::CrewMember {
            name: "Same resident".into(),
            role: "Bridge".into(),
        };
        let first = world.spawn(member.clone()).id();
        world
            .run_system_once(super::super::assign_crew_appearances)
            .unwrap();
        let saved = *world.get::<CrewAppearance>(first).unwrap();
        world.despawn(first);
        let returning = world.spawn(member).id();
        world
            .run_system_once(super::super::assign_crew_appearances)
            .unwrap();
        assert_eq!(world.get::<CrewAppearance>(returning), Some(&saved));
    }

    #[test]
    fn live_scene_selects_hair_and_reveal_without_moving_actor() {
        let mut world = World::new();
        let actor = world
            .spawn((
                Transform::from_xyz(3.0, 0.93, 7.0),
                crate::body::Bloodstream::default(),
            ))
            .id();
        let root = world
            .spawn((
                CrewBody {
                    crew: actor,
                    rest: Vec3::ZERO,
                    rest_rotation: Quat::IDENTITY,
                    face_variant: 0,
                    appearance: CrewAppearance {
                        hair_style: 2,
                        ..default()
                    },
                    prototype: true,
                    theme: 1,
                },
                Visibility::Hidden,
                ChildOf(actor),
            ))
            .id();
        let forms: Vec<_> = (0..5)
            .map(|i| {
                world
                    .spawn((
                        Name::new(format!("NpcForm{i}")),
                        Visibility::Inherited,
                        ChildOf(root),
                    ))
                    .id()
            })
            .collect();
        let hair: Vec<_> = (0..4)
            .map(|i| {
                world
                    .spawn((
                        Name::new(format!("NpcHair{i}")),
                        Visibility::Inherited,
                        ChildOf(root),
                    ))
                    .id()
            })
            .collect();
        let reveal: Vec<_> = (0..4)
            .map(|i| {
                world
                    .spawn((
                        Name::new(format!("NpcRevealHair{i}")),
                        Visibility::Inherited,
                        ChildOf(root),
                    ))
                    .id()
            })
            .collect();
        world.run_system_once(configure_models).unwrap();
        assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
        for (i, entity) in forms.iter().enumerate() {
            assert_eq!(
                world.get::<Visibility>(*entity),
                Some(&if i == 0 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                })
            );
        }
        for (i, entity) in hair.iter().enumerate() {
            assert_eq!(
                world.get::<Visibility>(*entity),
                Some(&if i == 2 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                })
            );
        }
        world
            .get_mut::<crate::body::Bloodstream>(actor)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Mutating, 10.0, 1.2);
        world.run_system_once(configure_models).unwrap();
        assert_eq!(
            world.get::<Visibility>(forms[3]),
            Some(&Visibility::Inherited)
        );
        assert_eq!(world.get::<Visibility>(forms[0]), Some(&Visibility::Hidden));
        world
            .entity_mut(actor)
            .insert(crate::changeling::ChangelingForm {
                revealed: true,
                ..default()
            });
        world.run_system_once(configure_models).unwrap();
        for (i, entity) in forms.iter().enumerate() {
            assert_eq!(
                world.get::<Visibility>(*entity),
                Some(&if i == 1 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                })
            );
        }
        assert!(hair
            .iter()
            .all(|entity| world.get::<Visibility>(*entity) == Some(&Visibility::Hidden)));
        for (i, entity) in reveal.iter().enumerate() {
            assert_eq!(
                world.get::<Visibility>(*entity),
                Some(&if i == 2 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                })
            );
        }
        assert_eq!(
            world.get::<Transform>(actor).unwrap().translation,
            Vec3::new(3.0, 0.93, 7.0)
        );
    }
    #[test]
    fn mutation_and_reveal_select_exactly_one_body() {
        assert_eq!(visual_form(None, 0.0), 0);
        assert_eq!(visual_form(None, 0.2), 2);
        assert_eq!(visual_form(None, 1.2), 3);
        assert_eq!(visual_form(None, 8.0), 4);
        let form = crate::changeling::ChangelingForm {
            revealed: true,
            ..default()
        };
        assert_eq!(visual_form(Some(&form), 3.0), 1);
    }
    #[test]
    fn appearance_survives_actual_network_encoding() {
        let appearance = CrewAppearance::random();
        let bytes = postcard::to_allocvec(&appearance).unwrap();
        assert_eq!(
            postcard::from_bytes::<CrewAppearance>(&bytes).unwrap(),
            appearance
        );
        assert!(appearance.hair_style < 4 && appearance.skin_tone < 4 && appearance.hair_color < 4);
    }
    #[test]
    fn bridge_and_service_clothes_match_the_door_palette() {
        assert_eq!(
            part_color(
                "NpcUniform__shirt",
                "Bridge",
                &default(),
                CultOutfit::Civilian,
                Color::WHITE
            ),
            Color::srgb(0.67, 0.58, 0.86)
        );
        assert_eq!(
            part_color(
                "NpcUniform__shirt",
                "Service",
                &default(),
                CultOutfit::Civilian,
                Color::WHITE
            ),
            Color::srgb(0.86, 0.48, 0.72)
        );
        assert_eq!(marker_index("NpcHairMesh__scalp", "NpcHair"), None);
    }
}
