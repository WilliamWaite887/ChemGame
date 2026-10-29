//! A delivery hatch's moving parts: the shutter that comes down when the lab
//! is closed and its counter is clear, and the call lamp over the chemist's
//! side that pulses while someone waits to be heard.
//!
//! Presentation only, run on every peer. Everything it reads already reaches
//! clients: `Shift` is broadcast, and `AtCounter`, `AwaitingConversation` and
//! `Order` replicate. Both parts are named nodes in the window's GLB
//! (`generate_delivery_window.py`), found once the scene has spawned.

use std::collections::HashMap;

use bevy::prelude::*;

use super::{DeliveryLane, DeliveryStations};
use crate::crew::{AtCounter, CrewMember};
use crate::machines::{Machine, MachineKind};
use crate::order_intake::{AwaitingConversation, GREETING_SECONDS};
use crate::orders::{Order, Shift};

/// The shutter's glTF Y scale when rolled up into its housing; the model is
/// exported at this, so a window whose node goes missing still works.
const SHUTTER_ROLLED: f32 = 0.02;
/// How fast the shutter travels, in fractions of the way per second.
const SHUTTER_RATE: f32 = 2.5;
/// The lamp's colour at full brightness, bright enough to bloom.
const LAMP_GLOW: LinearRgba = LinearRgba::rgb(8.0, 4.4, 0.8);

#[derive(Component)]
struct HatchShutter {
    window: Entity,
}

#[derive(Component)]
struct HatchLamp {
    window: Entity,
    material: Handle<StandardMaterial>,
    phase: f32,
}

/// On a window once both parts have been found.
#[derive(Component)]
struct HatchDressed;

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (find_hatch_parts, drive_shutters, drive_call_lamps)
            .chain()
            .run_if(in_state(crate::AppState::Playing)),
    );
}

/// Whether the shutter should be down: the lab has stopped taking requests
/// and nobody is left at this window to be served.
fn shutter_down(accepting: bool, occupied: bool) -> bool {
    !accepting && !occupied
}

/// Lamp pulses per second for a visitor who has waited `waited` seconds:
/// slow when they arrive, quick as their patience runs out.
fn pulse_rate(waited: f32) -> f32 {
    0.6 + 2.4 * (waited / GREETING_SECONDS).clamp(0.0, 1.0)
}

/// Which window someone is at: the counter they reached, or the order HUD's
/// rule while they have not reached one.
fn lane_of(member: &CrewMember, counter: Option<&AtCounter>) -> DeliveryLane {
    counter.map_or(
        if member.role == "Medical" {
            DeliveryLane::Medical
        } else {
            DeliveryLane::Public
        },
        |counter| counter.0,
    )
}

#[allow(clippy::type_complexity)]
fn find_hatch_parts(
    mut commands: Commands,
    windows: Query<(Entity, &Machine), Without<HatchDressed>>,
    children: Query<&Children>,
    names: Query<&Name>,
    lenses: Query<&MeshMaterial3d<StandardMaterial>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (window, machine) in &windows {
        if machine.kind != MachineKind::DeliveryWindow {
            continue;
        }
        let named = |suffix: &str| {
            children.iter_descendants(window).find(|part| {
                names
                    .get(*part)
                    .is_ok_and(|name| name.as_str().ends_with(suffix))
            })
        };
        let (Some(shutter), Some(lamp)) = (named("__Shutter"), named("__CallLamp")) else {
            continue;
        };
        // The lens is the node's mesh, or a primitive under it.
        let Some((lens, handle)) = std::iter::once(lamp)
            .chain(children.iter_descendants(lamp))
            .find_map(|part| lenses.get(part).ok().map(|m| (part, m.0.clone())))
        else {
            continue;
        };
        // Its own copy, so two windows' lamps never pulse together.
        let Some(own) = materials.get(&handle).cloned().map(|m| materials.add(m)) else {
            continue;
        };
        commands.entity(lens).insert((
            MeshMaterial3d(own.clone()),
            HatchLamp {
                window,
                material: own,
                phase: 0.0,
            },
        ));
        commands.entity(shutter).insert(HatchShutter { window });
        commands.entity(window).insert(HatchDressed);
    }
}

#[allow(clippy::type_complexity)]
fn drive_shutters(
    time: Res<Time>,
    shift: Option<Res<Shift>>,
    session: Option<Res<crate::session::SessionKind>>,
    stations: Option<Res<DeliveryStations>>,
    windows: Query<&Transform, (With<Machine>, Without<HatchShutter>)>,
    people: Query<(&CrewMember, Option<&AtCounter>), Or<(With<Order>, With<AwaitingConversation>)>>,
    mut shutters: Query<(&HatchShutter, &mut Transform)>,
) {
    // Training has no shift to close; its practice customer needs the hatch.
    let accepting = session.as_deref() == Some(&crate::session::SessionKind::Training)
        || shift.as_deref().is_none_or(|shift| shift.accepting_orders);
    let rate = (time.delta_secs() * SHUTTER_RATE).clamp(0.0, 1.0);
    for (shutter, mut transform) in &mut shutters {
        let Ok(window) = windows.get(shutter.window) else {
            continue;
        };
        let lane = stations
            .as_deref()
            .and_then(|stations| stations.lane_at(window.translation))
            .unwrap_or(DeliveryLane::Public);
        let occupied = people
            .iter()
            .any(|(member, counter)| lane_of(member, counter) == lane);
        let target = if shutter_down(accepting, occupied) {
            1.0
        } else {
            SHUTTER_ROLLED
        };
        let current = transform.scale.y;
        if current != target {
            let next = current + (target - current) * rate;
            transform.scale.y = if (next - target).abs() < 0.005 {
                target
            } else {
                next
            };
        }
    }
}

#[allow(clippy::type_complexity)]
fn drive_call_lamps(
    time: Res<Time>,
    stations: Option<Res<DeliveryStations>>,
    windows: Query<&Transform, With<Machine>>,
    waiting: Query<(
        Entity,
        &CrewMember,
        &AwaitingConversation,
        Option<&AtCounter>,
    )>,
    mut lamps: Query<&mut HatchLamp>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut since: Local<HashMap<Entity, f32>>,
) {
    let now = time.elapsed_secs();
    // When each visitor was first seen waiting, on this peer's own clock.
    since.retain(|visitor, _| waiting.get(*visitor).is_ok_and(|(_, _, w, _)| w.arrived));
    for (visitor, _, awaiting, _) in &waiting {
        if awaiting.arrived {
            since.entry(visitor).or_insert(now);
        }
    }
    for mut lamp in &mut lamps {
        let Ok(window) = windows.get(lamp.window) else {
            continue;
        };
        let lane = stations
            .as_deref()
            .and_then(|stations| stations.lane_at(window.translation))
            .unwrap_or(DeliveryLane::Public);
        // The longest wait at this window sets the pace.
        let longest = waiting
            .iter()
            .filter(|(_, member, awaiting, counter)| {
                awaiting.arrived && lane_of(member, *counter) == lane
            })
            .filter_map(|(visitor, ..)| since.get(&visitor).map(|start| now - start))
            .reduce(f32::max);
        let glow = match longest {
            Some(waited) => {
                lamp.phase = (lamp.phase + time.delta_secs() * pulse_rate(waited)).fract();
                0.35 + 0.65 * (0.5 + 0.5 * (lamp.phase * std::f32::consts::TAU).sin())
            }
            None => {
                lamp.phase = 0.0;
                0.0
            }
        };
        if let Some(mut material) = materials.get_mut(&lamp.material) {
            let emissive = LinearRgba {
                alpha: 1.0,
                ..LAMP_GLOW * glow
            };
            if material.emissive != emissive {
                material.emissive = emissive;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shutter_comes_down_only_when_closed_and_clear() {
        assert!(!shutter_down(true, false), "open for business");
        assert!(!shutter_down(true, true));
        assert!(!shutter_down(false, true), "still serving who is there");
        assert!(shutter_down(false, false));
    }

    #[test]
    fn the_lamp_quickens_as_patience_runs_out() {
        assert!(pulse_rate(0.0) < pulse_rate(GREETING_SECONDS * 0.5));
        assert!(pulse_rate(GREETING_SECONDS * 0.5) < pulse_rate(GREETING_SECONDS));
        assert_eq!(
            pulse_rate(GREETING_SECONDS),
            pulse_rate(GREETING_SECONDS * 3.0)
        );
    }

    /// The chain from named nodes to moving parts, on a stand-in of the
    /// window's spawned scene. Falsified by a name match that misses, a lamp
    /// sharing the model's material, or the shutter ignoring who is waiting.
    #[test]
    fn a_hatch_shuts_when_closed_and_clear_and_lights_for_a_visitor() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<StandardMaterial>>()
            .insert_resource(Shift::default())
            .add_systems(
                Update,
                (find_hatch_parts, drive_shutters, drive_call_lamps).chain(),
            );
        let shared = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let window = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::DeliveryWindow),
                Transform::default(),
            ))
            .id();
        let shutter = app
            .world_mut()
            .spawn((
                Name::new("MCH_DeliveryWindow__Shutter"),
                Transform::from_scale(Vec3::new(1.0, SHUTTER_ROLLED, 1.0)),
                ChildOf(window),
            ))
            .id();
        let lamp = app
            .world_mut()
            .spawn((Name::new("MCH_DeliveryWindow__CallLamp"), ChildOf(window)))
            .id();
        let lens = app
            .world_mut()
            .spawn((MeshMaterial3d(shared.clone()), ChildOf(lamp)))
            .id();
        let run = |app: &mut App| {
            for _ in 0..80 {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_millis(50));
                app.update();
            }
        };
        let glow = |app: &App| {
            let handle = &app
                .world()
                .get::<MeshMaterial3d<StandardMaterial>>(lens)
                .unwrap()
                .0;
            app.world()
                .resource::<Assets<StandardMaterial>>()
                .get(handle)
                .unwrap()
                .emissive
        };

        run(&mut app);
        assert_eq!(
            app.world().get::<Transform>(shutter).unwrap().scale.y,
            1.0,
            "a closed lab with nobody at the window shuts it"
        );
        assert_ne!(
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(lens)
                .unwrap()
                .0,
            shared,
            "each lamp pulses on its own copy"
        );
        assert_eq!(glow(&app), LinearRgba::BLACK);

        app.world_mut().spawn((
            CrewMember {
                name: "Engineer Okafor".into(),
                role: "Engineering".into(),
            },
            AwaitingConversation {
                id: 1,
                arrived: true,
            },
        ));
        run(&mut app);
        assert_eq!(
            app.world().get::<Transform>(shutter).unwrap().scale.y,
            SHUTTER_ROLLED,
            "someone still to serve keeps it open"
        );
        assert_ne!(glow(&app), LinearRgba::BLACK, "and lights the lamp");
    }

    /// The game finds both parts by name; a regenerated model that renamed
    /// or dropped either would leave a hatch with no shutter or lamp, silently.
    #[test]
    fn the_window_model_has_its_shutter_and_lamp() {
        let gltf = gltf::Gltf::open(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/3dassets/station_starter_kit/glb/machine_delivery_window.glb"
        ))
        .expect("the window model parses");
        let names: Vec<&str> = gltf.nodes().filter_map(|node| node.name()).collect();
        for part in [
            "MCH_DeliveryWindow__Shutter",
            "MCH_DeliveryWindow__CallLamp",
        ] {
            assert!(names.contains(&part), "the window model lost {part}");
        }
        let shutter = gltf
            .nodes()
            .find(|node| node.name() == Some("MCH_DeliveryWindow__Shutter"))
            .unwrap();
        let (_, _, scale) = shutter.transform().decomposed();
        assert!(
            (scale[1] - SHUTTER_ROLLED).abs() < 0.001,
            "exported rolled up, so a missing system still leaves the hatch open"
        );
    }
}
