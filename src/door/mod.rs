//! [`Door`] follows the exact shape `machines::Thermostat` already
//! established for "a bool that must read the same on every peer": a plain
//! replicated component, decided by the authority, reacted to everywhere
//! else. The things every peer derives from it — the leaves' slide animation,
//! whether the root blocks the player, and the open/close sound — are each
//! their own small
//! unguarded system, the same "presentation reads replicated state, nothing
//! reads it back" split `crisis::pulse_alert_lighting` and `fx` already use.

use bevy::math::Affine2;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::crew::CrewMember;
use crate::lab::{
    doorways, DoorPlacement, DoorSpots, Solid, DOOR_HEIGHT, DOOR_WIDTH, WALL_THICKNESS,
};
use crate::net::is_authority;
use crate::player::Chemist;
use crate::AppState;

/// Thinner than the wall itself — a leaf this deep still clips slightly into
/// the wall it slides past when open (there is no recessed pocket to slide
/// into, just a solid box), but a slim blade reads as a door doing that; a
/// leaf as thick as the wall read as a block doing it.
const LEAF_THICKNESS: f32 = WALL_THICKNESS * 0.4;

/// How close a chemist or crew member has to be for a door to open.
///
/// Generous on purpose — this is omnidirectional, unlike `interaction`'s
/// facing-dependent reach, and it should trigger before a walking body would
/// visibly bump the still-closed leaves rather than right as they arrive.
const DOOR_PROXIMITY: f32 = 2.2;

/// How fast a leaf slides, in fractions of the way there per second.
const SLIDE_RATE: f32 = 6.0;
/// Bleach can etch a door without defeating it. Structural acids and thermite
/// cross this threshold and hold the breach open permanently.
const STRUCTURAL_CORROSION: f32 = 1.0;

pub struct DoorPlugin;

impl Plugin for DoorPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(OnEnter(AppState::Playing), load_door_assets)
            .add_systems(
                Update,
                (
                    reconcile_doors.run_if(is_authority),
                    dress_door,
                    // Training seals the chemistry department inside the real
                    // station: every door stays shut (and solid) as spawned.
                    decide_door_state
                        .run_if(is_authority)
                        .run_if(not(crate::session::training_session)),
                    animate_door_leaves,
                    toggle_door_solid,
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// A door's state. Registered `.replicate::<Door>()` in `net`, next to
/// `Thermostat` — see the module doc for why the two are the same shape.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Door {
    pub open: bool,
    pub bridge_id: String,
    pub along_x: bool,
    pub skin: DoorSkin,
    /// Seconds the airlock remains failed open after an EMP.
    #[serde(default)]
    pub disabled_for: f32,
}

/// Which paint a door wears.
///
/// Part of the replicated [`Door`] rather than read from [`DoorSpotId`],
/// because that id stays on the authority: a client is handed the `Door`
/// component and has nothing else to look a department up from.
///
/// A department's door matches the floor route and the sign that lead to it —
/// the colors are `lab::tb`'s `WAYFINDING_SPECS`, and the sprites are
/// generated from the same list by `tools/gen_door_sprites.py`. Maintenance
/// is the deliberate exception: a crossover belongs to no department, so it
/// withholds the one cue every other door leads with and wears bare steel
/// whichever department it happens to open off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DoorSkin {
    Chemistry,
    Medical,
    Engineering,
    Security,
    Cargo,
    Bridge,
    Botany,
    Service,
    Maintenance,
}

impl DoorSkin {
    const ALL: [Self; 9] = [
        Self::Chemistry,
        Self::Medical,
        Self::Engineering,
        Self::Security,
        Self::Cargo,
        Self::Bridge,
        Self::Botany,
        Self::Service,
        Self::Maintenance,
    ];

    /// Reads the skin out of a `door_spot` id.
    ///
    /// Every id in `lab.map` is `door.<department>.<purpose>`, so the map
    /// already says which department a door belongs to and there is no second
    /// registry to keep in step with it. Purpose is checked first: a
    /// `door.security.maintenance` is a maintenance door, not a Security one.
    /// Anything unrecognised falls back to the neutral skin, which is the
    /// honest answer for a door whose department nobody has declared.
    pub(crate) fn from_spot_id(id: &str) -> Self {
        let mut parts = id.split('.').skip(1);
        let department = parts.next().unwrap_or_default();
        if parts.next() == Some("maintenance") {
            return Self::Maintenance;
        }
        match department {
            "chemistry" => Self::Chemistry,
            "medical" => Self::Medical,
            "engineering" => Self::Engineering,
            "security" => Self::Security,
            "cargo" => Self::Cargo,
            "bridge" => Self::Bridge,
            "botany" => Self::Botany,
            "service" => Self::Service,
            _ => Self::Maintenance,
        }
    }

    fn texture_path(self) -> &'static str {
        match self {
            Self::Chemistry => "textures/door_chemistry.png",
            Self::Medical => "textures/door_medical.png",
            Self::Engineering => "textures/door_engineering.png",
            Self::Security => "textures/door_security.png",
            Self::Cargo => "textures/door_cargo.png",
            Self::Bridge => "textures/door_bridge.png",
            Self::Botany => "textures/door_botany.png",
            Self::Service => "textures/door_service.png",
            Self::Maintenance => "textures/door_maintenance.png",
        }
    }
}

/// Chemical corrosion has defeated this door. Keeping this as replicated
/// state, rather than deleting the door entity, preserves navigation and its
/// visual hierarchy while making the breach permanent and observable.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Corroded {
    pub strength: f32,
}

/// Meshes and materials every leaf is drawn from. Its own small resource
/// rather than reaching into `lab`'s private `MachineAssets` — doors are not
/// machines, and this is one shared mesh handle either way.
#[derive(Resource)]
struct DoorAssets {
    leaf_mesh: Handle<Mesh>,
    /// Per skin, the material for the leaf on each side: the same sprite with
    /// a UV transform selecting its left or right half. Indexed by the `side`
    /// order `dress_door` spawns in, so `[0]` is the leaf at -X.
    leaves: std::collections::HashMap<DoorSkin, [Handle<StandardMaterial>; 2]>,
}

/// A unit cube whose UV mapping comes from each vertex's own local position
/// rather than which of the six faces it belongs to.
///
/// `Cuboid`'s stock mesh mirrors u between its +Z and -Z faces (correct for a
/// texture meant to wrap a physical object seamlessly) and puts v=0 at the
/// *bottom*, not the top — both fine for the flat color the door leaf used to
/// carry, and both wrong now that it carries `door_*.png`: a leaf shows one
/// half of a single unique sprite (see `DoorAssets::leaves`), and it has to
/// read right-side up, without mirroring, from either room a shut door
/// separates.
fn door_leaf_mesh() -> Mesh {
    let mut mesh = Mesh::from(Cuboid::new(1.0, 1.0, 1.0));
    let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
        Some(bevy::render::mesh::VertexAttributeValues::Float32x3(positions)) => positions.clone(),
        _ => unreachable!("Cuboid always stores Float32x3 positions"),
    };
    let uvs: Vec<[f32; 2]> = positions
        .iter()
        .map(|&[x, y, _z]| [x + 0.5, 0.5 - y])
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh
}

fn load_door_assets(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut leaves = std::collections::HashMap::new();
    for skin in DoorSkin::ALL {
        let sprite: Handle<Image> = asset_server.load(skin.texture_path());
        // Half the sprite across, all of it down. `ImagePlugin::default_nearest`
        // in `main` already keeps these hard-edged, like every other surface.
        let mut half = |u: f32| {
            materials.add(StandardMaterial {
                base_color_texture: Some(sprite.clone()),
                uv_transform: Affine2::from_scale_angle_translation(
                    Vec2::new(0.5, 1.0),
                    0.0,
                    Vec2::new(u, 0.0),
                ),
                // Painted plate, not bare metal: the sprite supplies the panel
                // seams and department color, so the surface only has to not
                // fight the station's lighting.
                perceptual_roughness: 0.62,
                metallic: 0.2,
                ..default()
            })
        };
        leaves.insert(skin, [half(0.0), half(0.5)]);
    }

    commands.insert_resource(DoorAssets {
        leaf_mesh: meshes.add(door_leaf_mesh()),
        leaves,
    });
}

/// Stable map identity used to reconcile airlocks without duplicating them.
#[derive(Component, Debug)]
struct DoorSpotId(String);

fn along_x(transform: Transform) -> bool {
    let axis = transform.rotation * Vec3::X;
    axis.x.abs() >= axis.z.abs()
}

/// Creates the door's state. Authority only — see `Door`'s doc and
/// `machines::spawn_machines`, the pattern this copies.
fn spawn_door_at(commands: &mut Commands, id: &str, placement: &DoorPlacement) {
    commands.spawn((
        Name::new(format!("Airlock [{id}]")),
        DoorSpotId(id.to_string()),
        Door {
            open: false,
            bridge_id: placement.bridge_id.clone(),
            along_x: along_x(placement.transform),
            skin: DoorSkin::from_spot_id(id),
            disabled_for: 0.0,
        },
        placement.transform,
        Visibility::default(),
        bevy_replicon::prelude::Replicated,
        crate::until_we_leave_the_lab(),
    ));
}

fn reconcile_doors(
    mut commands: Commands,
    spots: Res<DoorSpots>,
    mut existing: Query<(Entity, &DoorSpotId, &mut Door)>,
) {
    if !spots.is_changed() {
        return;
    }
    let mut found = std::collections::HashSet::new();
    for (entity, id, mut door) in &mut existing {
        let Some(placement) = spots.get(&id.0) else {
            commands.entity(entity).despawn();
            continue;
        };
        found.insert(id.0.clone());
        door.bridge_id.clone_from(&placement.bridge_id);
        door.along_x = along_x(placement.transform);
        commands.entity(entity).insert(placement.transform);
    }
    for (id, placement) in spots.iter() {
        if !found.contains(id) {
            spawn_door_at(&mut commands, id, placement);
        }
    }
}

/// A door's leaf. Carries its own `door` reference rather than reading the
/// parent through the hierarchy — the same shape `player::ChemistBody`
/// already uses to find the chemist it belongs to.
#[derive(Component)]
struct DoorLeaf {
    door: Entity,
    closed_local: Vec3,
    open_local: Vec3,
}

/// Gives a door its two leaves. Runs on both ends against `Added<Door>` —
/// on the authority the frame `spawn_doors` runs, on a client when
/// replication delivers the entity — same reasoning as `dress_machines`.
fn dress_door(
    mut commands: Commands,
    assets: Option<Res<DoorAssets>>,
    doors: Query<(Entity, &Door), Added<Door>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, door) in &doors {
        // A door whose skin somehow has no materials would otherwise spawn
        // invisible leaves that still block the player, which is far worse to
        // meet in game than a door in the wrong paint.
        let Some(leaves) = assets.leaves.get(&door.skin) else {
            warn!("no door materials loaded for {:?}", door.skin);
            continue;
        };
        // Meeting at the centre (closed) or slid a full leaf-width into
        // where the flanking wall segment already stands (open) — the same
        // gap `WallRun::segments()` cuts, worked out from the same axis.
        let axis = Vec3::X;
        let size = Vec3::new(DOOR_WIDTH * 0.5, DOOR_HEIGHT, LEAF_THICKNESS);
        for (index, side) in [-1.0f32, 1.0].into_iter().enumerate() {
            let closed_local = axis * (side * DOOR_WIDTH * 0.25) + Vec3::Y * DOOR_HEIGHT * 0.5;
            let open_local = closed_local + axis * (side * DOOR_WIDTH * 0.5);
            // A cuboid's front face runs u from -X to +X, so the leaf at -X
            // takes the sprite's left half and the two meet on the seam drawn
            // down the middle of it.
            let material = leaves[index].clone();
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    Mesh3d(assets.leaf_mesh.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(closed_local).with_scale(size),
                    DoorLeaf {
                        door: entity,
                        closed_local,
                        open_local,
                    },
                ));
            });
        }
    }
}

/// The proximity trigger. Authority only — same two-query shape as
/// `hazards::expose_to_smoke`: one for chemists, one for crew, both plain
/// `Transform` distance checks against the door's own position.
#[allow(clippy::type_complexity)]
fn decide_door_state(
    time: Res<Time>,
    mut doors: Query<(&Transform, &mut Door, Option<&Corroded>)>,
    chemists: Query<&Transform, (With<Chemist>, Without<Door>)>,
    crew: Query<&Transform, (With<CrewMember>, Without<Chemist>, Without<Door>)>,
) {
    for (door_transform, mut door, corroded) in &mut doors {
        // Taking `&mut Door` is not itself a change, but assigning the already
        // settled `0.0` is. That used to mark every idle door changed every
        // frame, which made every change-driven consumer (replication,
        // collision reconciliation and, historically, door audio) run at the
        // render frame rate. Only touch the component while the timer is
        // genuinely counting down.
        if door.disabled_for > 0.0 {
            door.disabled_for = (door.disabled_for - time.delta_secs()).max(0.0);
        }
        let near = |transform: &Transform| {
            transform.translation.distance(door_transform.translation) <= DOOR_PROXIMITY
        };
        let breached = corroded.is_some_and(|corrosion| corrosion.strength >= STRUCTURAL_CORROSION);
        let wants_open = door.disabled_for > 0.0
            || breached
            || chemists.iter().any(near)
            || crew.iter().any(near);
        if door.open != wants_open {
            door.open = wants_open;
        }
    }
}

/// Slides each leaf toward its door's target, and stops writing once it
/// arrives — the same approach-and-snap idiom `crisis::pulse_alert_lighting`
/// uses for the alert lights, so a settled door does not mark itself
/// `Changed` forever.
fn animate_door_leaves(
    time: Res<Time>,
    doors: Query<&Door>,
    mut leaves: Query<(&DoorLeaf, &mut Transform)>,
) {
    let t = (time.delta_secs() * SLIDE_RATE).clamp(0.0, 1.0);
    for (leaf, mut transform) in &mut leaves {
        let Ok(door) = doors.get(leaf.door) else {
            continue;
        };
        let target = if door.open {
            leaf.open_local
        } else {
            leaf.closed_local
        };
        if transform.translation == target {
            continue;
        }
        let next = transform.translation.lerp(target, t);
        transform.translation = if next.distance(target) < 0.01 {
            target
        } else {
            next
        };
    }
}

/// Blocks the player exactly while shut. `apply_move_input` already resolves
/// against every `Solid` in the world, so this is the only touch point
/// needed on the player-collision side.
fn toggle_door_solid(mut commands: Commands, doors: Query<(Entity, &Door), Changed<Door>>) {
    for (entity, door) in &doors {
        if door.open {
            commands.entity(entity).remove::<Solid>();
            continue;
        }
        let half_extents = if door.along_x {
            Vec3::new(DOOR_WIDTH * 0.5, DOOR_HEIGHT * 0.5, WALL_THICKNESS * 0.5)
        } else {
            Vec3::new(WALL_THICKNESS * 0.5, DOOR_HEIGHT * 0.5, DOOR_WIDTH * 0.5)
        };
        commands.entity(entity).insert(Solid { half_extents });
    }
}

#[cfg(test)]
mod tests {
    use bevy_replicon::prelude::ClientId;

    use super::*;
    use crate::lab::ROOMS;

    fn test_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, decide_door_state);
        app
    }

    fn door_at(app: &mut App, doorway_index: usize) -> Entity {
        let (run, center) = doorways().nth(doorway_index).expect("a real doorway");
        app.world_mut()
            .spawn((
                Door {
                    open: false,
                    bridge_id: format!("test.{doorway_index}"),
                    along_x: run.along_x,
                    skin: DoorSkin::Chemistry,
                    disabled_for: 0.0,
                },
                Transform::from_translation(run.point(center)),
            ))
            .id()
    }

    fn chemist_at(app: &mut App, position: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Transform::from_translation(position),
            ))
            .id()
    }

    fn crew_at(app: &mut App, position: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: "Bystander".to_string(),
                    role: "Service".to_string(),
                },
                Transform::from_translation(position),
            ))
            .id()
    }

    fn is_open(app: &App, door: Entity) -> bool {
        app.world().get::<Door>(door).unwrap().open
    }

    #[test]
    fn a_door_opens_for_a_nearby_chemist_and_closes_once_they_leave() {
        let mut app = test_app();
        let door = door_at(&mut app, 0);
        let (run, center) = doorways().next().unwrap();
        let at = run.point(center);
        let chemist = chemist_at(&mut app, at);

        app.update();
        assert!(
            is_open(&app, door),
            "a chemist standing in the doorway did not open it"
        );

        app.world_mut()
            .entity_mut(chemist)
            .get_mut::<Transform>()
            .unwrap()
            .translation = at + Vec3::new(50.0, 0.0, 50.0);
        app.update();
        assert!(
            !is_open(&app, door),
            "the door stayed open once the chemist walked far away"
        );
    }

    #[test]
    fn a_door_opens_for_a_nearby_crew_member_too() {
        let mut app = test_app();
        let door = door_at(&mut app, 0);
        let (run, center) = doorways().next().unwrap();
        crew_at(&mut app, run.point(center));

        app.update();
        assert!(
            is_open(&app, door),
            "a crew member standing in the doorway did not open it"
        );
    }

    #[test]
    fn a_far_off_body_never_opens_a_door() {
        let mut app = test_app();
        let door = door_at(&mut app, 0);
        // Somewhere in a different room entirely.
        chemist_at(&mut app, ROOMS[crate::lab::ANALYSIS].center());

        app.update();
        assert!(!is_open(&app, door), "a door opened for nobody near it");
    }

    #[derive(Resource, Default)]
    struct DoorChanges(usize);

    fn count_door_changes(doors: Query<(), Changed<Door>>, mut changes: ResMut<DoorChanges>) {
        changes.0 += doors.iter().count();
    }

    #[test]
    fn a_settled_idle_door_is_not_marked_changed_every_frame() {
        let mut app = test_app();
        app.init_resource::<DoorChanges>()
            .add_systems(Update, count_door_changes.after(decide_door_state));
        door_at(&mut app, 0);

        // First sight is legitimately Changed because the component is new.
        app.update();
        app.world_mut().resource_mut::<DoorChanges>().0 = 0;
        app.update();

        assert_eq!(
            app.world().resource::<DoorChanges>().0,
            0,
            "an idle door should not wake replication and presentation systems",
        );
    }

    #[test]
    fn only_structural_corrosion_defeats_a_door() {
        let mut app = test_app();
        let weak = door_at(&mut app, 0);
        app.world_mut()
            .entity_mut(weak)
            .insert(Corroded { strength: 0.4 });
        app.update();
        assert!(!is_open(&app, weak), "peroxide etching opened the door");

        app.world_mut()
            .entity_mut(weak)
            .insert(Corroded { strength: 1.5 });
        app.update();
        assert!(
            is_open(&app, weak),
            "structural acid did not breach the door"
        );
    }

    #[test]
    fn a_door_takes_its_department_from_its_map_id() {
        assert_eq!(
            DoorSkin::from_spot_id("door.chemistry.public"),
            DoorSkin::Chemistry
        );
        assert_eq!(
            DoorSkin::from_spot_id("door.botany.nursery"),
            DoorSkin::Botany
        );
        assert_eq!(
            DoorSkin::from_spot_id("door.service.chapel"),
            DoorSkin::Service
        );
        assert_eq!(
            DoorSkin::from_spot_id("door.engineering.atmos"),
            DoorSkin::Engineering
        );
    }

    #[test]
    fn a_maintenance_crossover_stays_neutral_whichever_department_it_opens_off() {
        for id in [
            "door.security.maintenance",
            "door.bridge.maintenance",
            "door.medical.maintenance",
            "door.cargo.maintenance",
        ] {
            assert_eq!(
                DoorSkin::from_spot_id(id),
                DoorSkin::Maintenance,
                "`{id}` should wear no department color",
            );
        }
    }

    #[test]
    fn an_unreadable_id_falls_back_to_the_neutral_skin() {
        for id in ["", "door", "door.xenobiology.public", "nonsense"] {
            assert_eq!(DoorSkin::from_spot_id(id), DoorSkin::Maintenance, "`{id}`");
        }
    }

    #[test]
    fn every_skin_has_its_sprite_on_disk() {
        for skin in DoorSkin::ALL {
            let path = std::path::Path::new("assets").join(skin.texture_path());
            assert!(
                path.exists(),
                "{skin:?} has no sprite at {} -- run tools/gen_door_sprites.py",
                path.display(),
            );
        }
    }

    #[test]
    fn a_shut_door_seals_its_opening_to_the_ceiling() {
        // Station walls in `lab.map` are cut the full way up for a doorway, so
        // a leaf shorter than the opening leaves a strip of the next room
        // visible over the top of a closed airlock.
        assert_eq!(
            DOOR_HEIGHT, 3.0,
            "a door must match the station's floor-to-ceiling height",
        );
    }

    #[test]
    fn map_spots_reconcile_to_semantic_doors() {
        // A changed map registry creates exactly one door for each stable id.
        let mut app = App::new();
        let mut spots = DoorSpots::default();
        spots.insert(
            "door.test",
            "bridge.test",
            Transform::from_xyz(3.0, 0.0, 4.0),
        );
        app.insert_resource(spots);
        app.add_systems(Update, reconcile_doors);
        app.update();

        let mut doors = app.world_mut().query::<(&Door, &Transform, &Visibility)>();
        let found: Vec<(&Door, &Transform, &Visibility)> = doors.iter(app.world()).collect();
        assert_eq!(
            found.len(),
            1,
            "expected exactly one door, found {}",
            found.len()
        );

        let (door, transform, visibility) = found[0];
        assert_eq!(door.bridge_id, "bridge.test");
        assert_eq!(transform.translation, Vec3::new(3.0, 0.0, 4.0));
        assert_eq!(*visibility, Visibility::Inherited);
    }
}
