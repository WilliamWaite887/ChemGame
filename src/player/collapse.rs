//! First-person counterpart to the character's procedural ragdoll fall.

use bevy::prelude::*;

use super::Look;
#[cfg(test)]
use super::EYE_HEIGHT;

const FLOOR_EYE_HEIGHT: f32 = 0.28;
const GET_UP_SECONDS: f32 = 0.65;

#[derive(Component, Default)]
pub(crate) struct CollapseView {
    down: bool,
    damage_collapse: bool,
    age: f32,
    weight: f32,
    yaw: f32,
    pitch: f32,
    drop: f32,
    rotation: Quat,
}

impl CollapseView {
    pub(super) fn apply(
        &mut self,
        camera: &mut Transform,
        look: &Look,
        eye: f32,
        collapsed: bool,
        unconscious: bool,
        dt: f32,
    ) {
        let down = collapsed || unconscious;
        if down {
            if !self.down {
                self.age = 0.0;
                self.yaw = look.yaw;
                self.pitch = look.pitch;
            }
            self.age += dt;
            self.weight = 1.0;
            self.damage_collapse = collapsed;
            // Same accelerating fall and landing cadence as the visible body.
            // Keep the eye inside the standing footprint and above the floor,
            // so collapsing next to a wall never pushes the view through it.
            let (tip, bounce) = crate::character_animation::fall_curve(self.age);
            // `eye` is this species' standing height, so every body lands
            // its eyes at the same height off the floor.
            self.drop = (eye - FLOOR_EYE_HEIGHT) * tip - bounce * 0.25;
            self.rotation = Quat::from_rotation_y(self.yaw)
                * Quat::from_rotation_x(self.pitch.lerp(1.30, tip))
                * Quat::from_rotation_z(0.22 * tip);
        } else if self.damage_collapse {
            // Recovery/respawn restores a standing camera under the blackout.
            self.weight = 0.0;
            self.damage_collapse = false;
        } else {
            // Waking from sedation stays in place and eases back to eye level.
            self.weight = (self.weight - dt / GET_UP_SECONDS).max(0.0);
        }
        self.down = down;
        if self.weight > 0.0 {
            camera.translation.y -= self.drop * self.weight;
            camera.rotation = camera.rotation.slerp(self.rotation, self.weight);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::{Bloodstream, Body};
    use crate::player::{follow_chemist, LocalPlayer, PlayerCamera};
    use std::time::Duration;

    fn setup() -> (App, Entity, Entity) {
        setup_as(None)
    }

    fn setup_as(look: Option<crate::crew::CrewAppearance>) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, follow_chemist);
        // Raised floor proves the drop is relative to the player's deck.
        let player = app
            .world_mut()
            .spawn((
                LocalPlayer,
                Look::default(),
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(2.0, EYE_HEIGHT + 4.0, 3.0),
            ))
            .id();
        if let Some(look) = look {
            app.world_mut().entity_mut(player).insert(look);
        }
        let camera = app
            .world_mut()
            .spawn((PlayerCamera { chemist: player }, Transform::default()))
            .id();
        (app, player, camera)
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    #[test]
    fn damage_collapse_camera_falls_then_respawns_upright() {
        let (mut app, player, camera) = setup();
        app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true;
        step(&mut app, 0.225);
        let at = app.world().get::<Transform>(camera).unwrap();
        assert!(at.translation.y < 4.0 + EYE_HEIGHT);
        assert!(at.translation.y > 4.0 + FLOOR_EYE_HEIGHT);
        assert_ne!(at.rotation, Quat::IDENTITY);
        step(&mut app, 0.225);
        let at = app.world().get::<Transform>(camera).unwrap();
        assert!((at.translation.y - (4.0 + FLOOR_EYE_HEIGHT)).abs() < 0.001);
        assert!(at.forward().y > 0.9, "lying on the back like the ragdoll");
        let recovered = crate::lab::MEDBAY_DROP.with_y(EYE_HEIGHT);
        app.world_mut()
            .entity_mut(player)
            .insert((Body::default(), Transform::from_translation(recovered)));
        step(&mut app, 0.016);
        let at = app.world().get::<Transform>(camera).unwrap();
        assert_eq!(at.translation, recovered);
        assert_eq!(at.rotation, Quat::IDENTITY);
    }

    #[test]
    fn passing_out_camera_stays_above_its_floor_and_rises_on_waking() {
        let (mut app, player, camera) = setup();
        app.world_mut()
            .get_mut::<Bloodstream>(player)
            .unwrap()
            .0
            .add_status(chem_sim::StatusKind::Sedated, 10.0, 2.0);
        for _ in 0..60 {
            step(&mut app, 1.0 / 60.0);
            let at = app.world().get::<Transform>(camera).unwrap();
            assert!(at.translation.y >= 4.0 + FLOOR_EYE_HEIGHT - 0.001);
            assert_eq!((at.translation.x, at.translation.z), (2.0, 3.0));
        }
        assert!(!app.world().get::<Body>(player).unwrap().0.collapsed);
        assert!(app
            .world()
            .get::<crate::body::MedbayRetrieval>(player)
            .is_none());
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation.y,
            4.0 + EYE_HEIGHT
        );
        app.world_mut()
            .entity_mut(player)
            .insert(Bloodstream::default());
        step(&mut app, GET_UP_SECONDS * 0.5);
        let y = app.world().get::<Transform>(camera).unwrap().translation.y;
        assert!(y > 4.0 + FLOOR_EYE_HEIGHT && y < 4.0 + EYE_HEIGHT);
        step(&mut app, GET_UP_SECONDS * 0.5);
        assert_eq!(
            app.world().get::<Transform>(camera).unwrap().translation.y,
            4.0 + EYE_HEIGHT
        );
    }

    #[test]
    fn eye_height_follows_the_species_and_every_fall_lands_on_the_floor() {
        use crate::crew::{appearance::CrewSpecies, CrewAppearance};
        let standing = |species| {
            let (mut app, _, camera) = setup_as(Some(CrewAppearance {
                species,
                ..default()
            }));
            step(&mut app, 0.016);
            app.world().get::<Transform>(camera).unwrap().translation.y - 4.0
        };
        let human = standing(CrewSpecies::HumanFeminine);
        let brine = standing(CrewSpecies::Brine);
        let cairn = standing(CrewSpecies::Cairn);
        assert!((human - EYE_HEIGHT).abs() < 1e-5);
        assert!(cairn > human && human > brine, "{cairn} > {human} > {brine}");
        assert!((cairn / human - 1.96 / 1.78).abs() < 1e-4);

        for species in [CrewSpecies::Brine, CrewSpecies::Cairn] {
            let (mut app, player, camera) = setup_as(Some(CrewAppearance {
                species,
                ..default()
            }));
            app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true;
            step(&mut app, 0.45);
            let y = app.world().get::<Transform>(camera).unwrap().translation.y;
            assert!((y - (4.0 + FLOOR_EYE_HEIGHT)).abs() < 0.001, "{species:?}: {y}");
        }
    }
}
