//! What the lab shows about each department's stock, where the chemist is:
//!
//! - over every supply intake, a plaque with the department's name on its
//!   colour, and a line saying how its stock stands, or that a box is waiting
//!   to be collected;
//! - the intake's power light, lit by the same reading: steady while stocked,
//!   a slow amber pulse when low, a fast red one when out, dark while the
//!   department takes nothing from Chemistry;
//! - the Mixing Hall's wall ticker, showing all seven departments and the
//!   most pressing shortage;
//! - each Supply Dock box in its own department's enamel and emblem, where
//!   the model it shares with Medical has a teal cross;
//! - the donation lever beside the Prep doorway, its handle swinging on
//!   every pull.
//!
//! Presentation only, run on every peer. Everything it reads replicates:
//! `IntakeDepartment`, `DonationSealed`, `DonationLever`, and the
//! `PublicDepartmentStatus` and `PublicAidStatus` rows. The light and the
//! cross are `__PowerLight` and `__Cross*` nodes in the intake's GLB
//! (`build_medical_intake.py`), found once the scene has spawned.

use bevy::prelude::*;

use super::tb::{pixel_mesh, pixel_sign_text_mesh, SIGN_TEXT_MARGIN};
use crate::machines::{DonationSealed, IntakeDepartment};
use crate::orders::Department;
use crate::utility_ai::{DonationLever, PublicAidStatus, PublicDepartmentStatus, StockLevel};

mod ticker;
pub(crate) use ticker::priority as ticker_priority;

/// The plaque over a box, and where it hangs on the box's root: centred over
/// its top edge, flat to the wall behind it.
const PLAQUE: Vec2 = Vec2::new(1.0, 0.34);
const PLAQUE_AT: Vec3 = Vec3::new(0.0, 0.6, -0.15);
const PLAQUE_DEPTH: f32 = 0.04;
const BAND_HEIGHT: f32 = 0.05;

/// How a department's stock reads on its signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stock {
    /// Out first, so sorting puts the most pressing need first.
    Out,
    Low,
    Stocked,
    /// The store has not opened yet (`supply::mark_offline_reserves`):
    /// nothing is drawn from it, though a useful bottle still goes in.
    Unneeded,
    /// The department stocks nothing from Chemistry.
    Untaken,
}

impl Stock {
    fn of(department: Department, status: Option<&PublicDepartmentStatus>) -> Self {
        if crate::utility_ai::stock_classes(department).is_empty() {
            return Stock::Untaken;
        }
        match status {
            Some(status) if status.takes_stock => match status.supply {
                StockLevel::Out => Stock::Out,
                StockLevel::Low => Stock::Low,
                StockLevel::Stocked => Stock::Stocked,
            },
            _ => Stock::Unneeded,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Stock::Out => "DEPLETED",
            Stock::Low => "LOW",
            Stock::Stocked => "STOCKED",
            Stock::Unneeded => "STANDBY",
            Stock::Untaken => "INTAKE INACTIVE",
        }
    }

    /// The light's colour at full brightness, pulses per second (none is
    /// steady), and the dimmest a pulse goes.
    fn lamp(self) -> (LinearRgba, f32, f32) {
        match self {
            Stock::Out => (LinearRgba::rgb(9.0, 0.6, 0.4), 2.4, 0.1),
            Stock::Low => (LinearRgba::rgb(8.0, 4.4, 0.8), 0.6, 0.25),
            Stock::Stocked => (LinearRgba::rgb(0.3, 2.0, 0.6), 0.0, 1.0),
            Stock::Unneeded | Stock::Untaken => (LinearRgba::BLACK, 0.0, 0.0),
        }
    }
}

/// What a box's plaque says under its name.
fn plaque_line(stock: Stock, sealed: bool) -> &'static str {
    if sealed {
        "COLLECTION PENDING"
    } else {
        stock.word()
    }
}

fn status_of<'a>(
    rows: &'a Query<&PublicDepartmentStatus>,
    department: Department,
) -> Option<&'a PublicDepartmentStatus> {
    rows.iter().find(|status| status.department == department)
}

#[derive(Component)]
struct IntakeLamp {
    intake: Entity,
    material: Handle<StandardMaterial>,
    phase: f32,
}

#[derive(Component)]
struct IntakeLampFound;

#[derive(Component)]
struct Dressed;

/// A line of lettering kept in step with what it shows: no wider than
/// `width`, and `tall` high where the width allows.
#[derive(Component)]
struct SignLine {
    shown: String,
    width: f32,
    tall: f32,
}

const NAME_TALL: f32 = 0.1;
const STATE_TALL: f32 = 0.06;

/// Lettering `tall` high and no wider than `width`, centred on the origin.
fn lettering(text: &str, width: f32, tall: f32) -> Mesh {
    pixel_sign_text_mesh(text, width + SIGN_TEXT_MARGIN.x, tall + SIGN_TEXT_MARGIN.y)
}

/// Which box a plaque line speaks for.
#[derive(Component)]
struct PlaqueOf(Entity);

#[derive(Resource)]
struct SignAssets {
    plaque: Handle<Mesh>,
    band: Handle<Mesh>,
    backing: Handle<StandardMaterial>,
    lettering: Handle<StandardMaterial>,
}

pub(super) fn register(app: &mut App) {
    app.add_systems(OnEnter(crate::AppState::Playing), (load_sign_assets, ticker::load_assets))
        .add_systems(
            Update,
            (
                find_intake_lamps,
                drive_intake_lamps,
                dress_plaques,
                redecorate_boxes,
                dress_levers,
                swing_levers,
                ticker::dress,
                write_plaque_lines,
                ticker::refresh,
                redraw_sign_lines,
            )
                .chain()
                .run_if(in_state(crate::AppState::Playing)),
        );
}

/// A department's emblem, painted where Medical's box has its cross: eleven
/// rows of eleven dots in the sign font's hand. Medical keeps its cross.
#[rustfmt::skip]
fn emblem(department: Department) -> Option<[&'static str; 11]> {
    Some(match department {
        Department::Medical => return None,
        // A shield.
        Department::Security => [
            "###########", "###########", "##.......##", "##.......##",
            "##.......##", ".##.....##.", ".##.....##.", "..##...##..",
            "...##.##...", "....###....", ".....#.....",
        ],
        // A strapped crate.
        Department::Cargo => [
            "###########", "##.......##", "#.#.....#.#", "#..#...#..#",
            "#...#.#...#", "#....#....#", "#...#.#...#", "#..#...#..#",
            "#.#.....#.#", "##.......##", "###########",
        ],
        // A gear.
        Department::Engineering => [
            "....###....", ".##.###.##.", ".#########.", "..###.###..",
            "####...####", "###.....###", "####...####", "..###.###..",
            ".#########.", ".##.###.##.", "....###....",
        ],
        // A sprout.
        Department::Botany => [
            ".##.....##.", "####...####", "#####.#####", ".####.####.",
            "..###.###..", "....#.#....", ".....#.....", ".....#.....",
            ".....#.....", "..#######..", ".#########.",
        ],
        // A serving cloche.
        Department::Service => [
            "...........", ".....#.....", "....###....", "..#######..",
            ".##.######.", ".#.#######.", "###########", "###########",
            "...........", "###########", "...........",
        ],
        // A star.
        Department::Bridge => [
            ".....#.....", ".....#.....", "....###....", "....###....",
            "###########", ".#########.", "..#######..", "...#####...",
            "..###.###..", "..##...##..", ".#.......#.",
        ],
    })
}

/// One emblem dot, metres: eleven span the cross they replace.
const EMBLEM_CELL: f32 = 0.01;
/// How far the emblem stands off its field's centre: just proud of the face.
const EMBLEM_LIFT: f32 = 0.0105;

fn emblem_mesh(rows: &[&str; 11]) -> Mesh {
    pixel_mesh(
        rows.iter().enumerate().flat_map(|(row, line)| {
            line.chars().enumerate().filter(|(_, dot)| *dot == '#').map(move |(column, _)| {
                Vec2::new(column as f32 - 5.0, 5.0 - row as f32) * EMBLEM_CELL
            })
        }),
        EMBLEM_CELL,
    )
}

#[derive(Component)]
struct Redecorated;

/// Paints a Supply Dock box in its department: the enamel (cross field,
/// stripe and lip) in its colour, its emblem where the cross was. Both come
/// from the department's accent the way Medical's own teal and pale cross
/// come from Medical's: enamel at half the accent, marks most of the way to
/// white. Waits for the model's scene to spawn.
#[allow(clippy::type_complexity)]
fn redecorate_boxes(
    mut commands: Commands,
    intakes: Query<(Entity, &IntakeDepartment), Without<Redecorated>>,
    children: Query<&Children>,
    names: Query<&Name>,
    paints: Query<&MeshMaterial3d<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (intake, department) in &intakes {
        let Some(rows) = emblem(department.0) else {
            commands.entity(intake).insert(Redecorated);
            continue;
        };
        let part = |suffix: &str| {
            children.iter_descendants(intake).find(|part| {
                names
                    .get(*part)
                    .is_ok_and(|name| name.as_str().ends_with(suffix))
            })
        };
        // A node's paint is on the node itself or on a primitive under it.
        let paint = |node: Entity| {
            std::iter::once(node)
                .chain(children.iter_descendants(node))
                .find_map(|part| paints.get(part).ok().map(|paint| paint.0.clone()))
        };
        let (Some(field), Some(arms), Some(upright)) =
            (part("__CrossField"), part("__CrossArms"), part("__CrossUpright"))
        else {
            continue;
        };
        let (Some(old_enamel), Some(old_mark)) = (paint(field), paint(arms)) else {
            continue;
        };
        let (Some(mut enamel), Some(mut mark)) = (
            materials.get(&old_enamel).cloned(),
            materials.get(&old_mark).cloned(),
        ) else {
            continue;
        };
        let accent = crate::ui::department_accent(department.0).to_linear();
        enamel.base_color = (accent * 0.5).with_alpha(1.0).into();
        let pale = accent * 0.3 + LinearRgba::rgb(0.7, 0.7, 0.7);
        mark.base_color = pale.with_alpha(1.0).into();
        mark.emissive = (pale * 0.2).with_alpha(1.0);
        mark.cull_mode = None;
        let (enamel, mark) = (materials.add(enamel), materials.add(mark));
        for part in children.iter_descendants(intake) {
            match paints.get(part) {
                Ok(paint) if paint.0 == old_enamel => {
                    commands.entity(part).insert(MeshMaterial3d(enamel.clone()));
                }
                // The indicator's tick marks share the cross's paint.
                Ok(paint) if paint.0 == old_mark => {
                    commands.entity(part).insert(MeshMaterial3d(mark.clone()));
                }
                _ => {}
            }
        }
        commands.entity(arms).insert(Visibility::Hidden);
        commands.entity(upright).insert(Visibility::Hidden);
        commands.entity(field).with_child((
            Name::new(format!("{} emblem", department.0.label())),
            Mesh3d(meshes.add(emblem_mesh(&rows))),
            MeshMaterial3d(mark),
            Transform::from_xyz(0.0, 0.0, EMBLEM_LIFT),
        ));
        commands.entity(intake).insert(Redecorated);
    }
}

/// The lever's plate and its plaque, from the wall face out, metres.
const LEVER_PLATE: Vec3 = Vec3::new(0.16, 0.3, 0.03);
const LEVER_PLAQUE: Vec3 = Vec3::new(0.44, 0.11, 0.03);
/// The handle's angle about its pivot, radians: up and out at rest, down when
/// pulled.
const LEVER_REST: f32 = -0.6;
const LEVER_PULLED: f32 = 0.8;
/// Seconds a pull takes going down, held down, and springing back.
const LEVER_THROW: f32 = 0.12;
const LEVER_HOLD: f32 = 0.18;
const LEVER_RETURN: f32 = 0.5;

/// The pivot of a lever's handle, swung by [`swing_levers`].
#[derive(Component)]
struct LeverHandle {
    lever: Entity,
    seen: u32,
    since: f32,
}

/// Builds the donation lever: a plate on the wall, a steel handle with a red
/// knob, and a plaque over it naming what it does.
fn dress_levers(
    mut commands: Commands,
    assets: Option<Res<SignAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    levers: Query<(Entity, &DonationLever), Without<Dressed>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, lever) in &levers {
        let steel = materials.add(StandardMaterial {
            base_color: Color::srgb(0.62, 0.66, 0.7),
            metallic: 0.85,
            perceptual_roughness: 0.3,
            ..default()
        });
        let knob = materials.add(StandardMaterial {
            base_color: Color::srgb(0.85, 0.16, 0.1),
            perceptual_roughness: 0.45,
            ..default()
        });
        let face = LEVER_PLATE.z;
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                parent.spawn((
                    Mesh3d(meshes.add(Cuboid::from_size(LEVER_PLATE))),
                    MeshMaterial3d(assets.backing.clone()),
                    Transform::from_xyz(0.0, 0.0, face * 0.5),
                ));
                let plaque_y = LEVER_PLATE.y * 0.5 + LEVER_PLAQUE.y * 0.5 + 0.03;
                parent.spawn((
                    Mesh3d(meshes.add(Cuboid::from_size(LEVER_PLAQUE))),
                    MeshMaterial3d(assets.backing.clone()),
                    Transform::from_xyz(0.0, plaque_y, LEVER_PLAQUE.z * 0.5),
                ));
                parent.spawn((
                    Mesh3d(meshes.add(lettering("DONATE ALL", LEVER_PLAQUE.x * 0.86, STATE_TALL))),
                    MeshMaterial3d(assets.lettering.clone()),
                    Transform::from_xyz(0.0, plaque_y, LEVER_PLAQUE.z * 1.02),
                ));
                parent
                    .spawn((
                        LeverHandle {
                            lever: entity,
                            seen: lever.pulls,
                            since: f32::INFINITY,
                        },
                        Transform::from_xyz(0.0, -0.04, face)
                            .with_rotation(Quat::from_rotation_x(LEVER_REST)),
                        Visibility::default(),
                    ))
                    .with_children(|handle| {
                        handle.spawn((
                            Mesh3d(meshes.add(Cylinder::new(0.028, 0.07))),
                            MeshMaterial3d(steel.clone()),
                            Transform::from_rotation(Quat::from_rotation_z(
                                std::f32::consts::FRAC_PI_2,
                            )),
                        ));
                        handle.spawn((
                            Mesh3d(meshes.add(Cuboid::new(0.02, 0.02, 0.17))),
                            MeshMaterial3d(steel),
                            Transform::from_xyz(0.0, 0.0, 0.085),
                        ));
                        handle.spawn((
                            Mesh3d(meshes.add(Sphere::new(0.03))),
                            MeshMaterial3d(knob),
                            Transform::from_xyz(0.0, 0.0, 0.175),
                        ));
                    });
            });
    }
}

/// How far down a handle is, `since` seconds into a pull: 0 at rest, 1 down.
fn lever_travel(since: f32) -> f32 {
    if since < LEVER_THROW {
        since / LEVER_THROW
    } else if since < LEVER_THROW + LEVER_HOLD {
        1.0
    } else {
        1.0 - ((since - LEVER_THROW - LEVER_HOLD) / LEVER_RETURN).min(1.0)
    }
}

fn swing_levers(
    time: Res<Time>,
    levers: Query<&DonationLever>,
    mut handles: Query<(&mut LeverHandle, &mut Transform)>,
) {
    for (mut handle, mut transform) in &mut handles {
        let Ok(lever) = levers.get(handle.lever) else {
            continue;
        };
        if lever.pulls != handle.seen {
            handle.seen = lever.pulls;
            handle.since = 0.0;
        }
        handle.since += time.delta_secs();
        let angle = LEVER_REST + (LEVER_PULLED - LEVER_REST) * lever_travel(handle.since);
        let rotation = Quat::from_rotation_x(angle);
        if transform.rotation != rotation {
            transform.rotation = rotation;
        }
    }
}

fn load_sign_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(SignAssets {
        plaque: meshes.add(Cuboid::new(PLAQUE.x, PLAQUE.y, PLAQUE_DEPTH)),
        band: meshes.add(Cuboid::new(PLAQUE.x, BAND_HEIGHT, PLAQUE_DEPTH * 0.5)),
        backing: materials.add(StandardMaterial {
            base_color: Color::srgb(0.025, 0.035, 0.045),
            perceptual_roughness: 0.82,
            metallic: 0.18,
            ..default()
        }),
        lettering: materials.add(StandardMaterial {
            base_color: Color::srgb(0.92, 1.0, 0.62),
            emissive: LinearRgba::new(1.6, 1.9, 0.65, 1.0),
            unlit: true,
            double_sided: true,
            cull_mode: None,
            ..default()
        }),
    });
}

#[allow(clippy::type_complexity)]
fn find_intake_lamps(
    mut commands: Commands,
    intakes: Query<Entity, (With<IntakeDepartment>, Without<IntakeLampFound>)>,
    children: Query<&Children>,
    names: Query<&Name>,
    lenses: Query<&MeshMaterial3d<StandardMaterial>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for intake in &intakes {
        let Some(light) = children.iter_descendants(intake).find(|part| {
            names
                .get(*part)
                .is_ok_and(|name| name.as_str().ends_with("__PowerLight"))
        }) else {
            continue;
        };
        // The lens is the node's mesh, or a primitive under it.
        let Some((lens, handle)) = std::iter::once(light)
            .chain(children.iter_descendants(light))
            .find_map(|part| lenses.get(part).ok().map(|m| (part, m.0.clone())))
        else {
            continue;
        };
        // Its own copy, dark glass, so each box's light is its own.
        let Some(own) = materials.get(&handle).cloned().map(|mut material| {
            material.base_color = Color::srgb(0.06, 0.07, 0.07);
            materials.add(material)
        }) else {
            continue;
        };
        commands.entity(lens).insert((
            MeshMaterial3d(own.clone()),
            IntakeLamp {
                intake,
                material: own,
                phase: 0.0,
            },
        ));
        commands.entity(intake).insert(IntakeLampFound);
    }
}

fn drive_intake_lamps(
    time: Res<Time>,
    intakes: Query<&IntakeDepartment>,
    rows: Query<&PublicDepartmentStatus>,
    mut lamps: Query<&mut IntakeLamp>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for mut lamp in &mut lamps {
        let Ok(department) = intakes.get(lamp.intake) else {
            continue;
        };
        let (color, rate, floor) = Stock::of(department.0, status_of(&rows, department.0)).lamp();
        let glow = if rate > 0.0 {
            lamp.phase = (lamp.phase + time.delta_secs() * rate).fract();
            floor + (1.0 - floor) * (0.5 + 0.5 * (lamp.phase * std::f32::consts::TAU).sin())
        } else {
            lamp.phase = 0.0;
            floor
        };
        if let Some(mut material) = materials.get_mut(&lamp.material) {
            let emissive = LinearRgba {
                alpha: 1.0,
                ..color * glow
            };
            if material.emissive != emissive {
                material.emissive = emissive;
            }
        }
    }
}

/// Hangs a plaque over each box: its department's name over a stripe of its
/// colour, and a line under it kept current by [`write_plaque_lines`].
fn dress_plaques(
    mut commands: Commands,
    assets: Option<Res<SignAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    intakes: Query<(Entity, &IntakeDepartment), Without<Dressed>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (intake, department) in &intakes {
        let name = meshes.add(lettering(department.0.label(), PLAQUE.x * 0.9, NAME_TALL));
        let band = materials.add(StandardMaterial {
            base_color: crate::ui::department_accent(department.0),
            unlit: true,
            ..default()
        });
        let face = PLAQUE_DEPTH * 0.51;
        commands
            .entity(intake)
            .insert(Dressed)
            .with_children(|parent| {
                parent
                    .spawn((
                        Name::new(format!("{} plaque", department.0.label())),
                        Mesh3d(assets.plaque.clone()),
                        MeshMaterial3d(assets.backing.clone()),
                        Transform::from_translation(PLAQUE_AT),
                        Visibility::default(),
                    ))
                    .with_children(|plaque| {
                        plaque.spawn((
                            Mesh3d(assets.band.clone()),
                            MeshMaterial3d(band),
                            Transform::from_xyz(0.0, (BAND_HEIGHT - PLAQUE.y) * 0.5, face),
                        ));
                        plaque.spawn((
                            Mesh3d(name),
                            MeshMaterial3d(assets.lettering.clone()),
                            Transform::from_xyz(0.0, 0.065, face),
                        ));
                        plaque.spawn((
                            PlaqueOf(intake),
                            SignLine {
                                shown: String::new(),
                                width: PLAQUE.x * 0.9,
                                tall: STATE_TALL,
                            },
                            Mesh3d::default(),
                            MeshMaterial3d(assets.lettering.clone()),
                            Transform::from_xyz(0.0, -0.055, face),
                        ));
                    });
            });
    }
}

fn write_plaque_lines(
    intakes: Query<(&IntakeDepartment, Has<DonationSealed>)>,
    rows: Query<&PublicDepartmentStatus>,
    aid: Query<&PublicAidStatus>,
    mut lines: Query<(&PlaqueOf, &mut SignLine)>,
) {
    for (of, mut line) in &mut lines {
        let Ok((department, sealed)) = intakes.get(of.0) else {
            continue;
        };
        let text = if !sealed {
            ticker_priority(aid.iter().filter(|aid| aid.department == department.0)).map(
                |(department, class, level)| {
                    format!(
                        "{} {}",
                        crate::utility_ai::supply::stock_name(department, class),
                        if level == StockLevel::Out { "DEPLETED" } else { "LOW" }
                    )
                },
            )
        } else {
            None
        }
        .unwrap_or_else(|| {
            plaque_line(
                Stock::of(department.0, status_of(&rows, department.0)),
                sealed,
            )
            .to_string()
        });
        if line.shown != text {
            line.shown = text;
        }
    }
}

/// Rebuilds a line's lettering when what it shows has changed. A blank line
/// gets no mesh at all: Bevy 0.19 never allocates a mesh with no vertices
/// but still copies it, logging a slab "use-after-free" error each time.
fn redraw_sign_lines(
    mut meshes: ResMut<Assets<Mesh>>,
    mut lines: Query<(&SignLine, &mut Mesh3d), Changed<SignLine>>,
) {
    for (line, mut mesh) in &mut lines {
        mesh.0 = if line.shown.trim().is_empty() {
            Handle::default()
        } else {
            meshes.add(lettering(&line.shown, line.width, line.tall))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orders::Remedy;
    use chem_sim::Units;

    /// Builds the schedule, which is where two of a system's own parameters
    /// that clash (B0001) would panic: a clash no build or other test sees.
    #[test]
    fn the_schedule_builds_without_query_conflicts() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((
            find_intake_lamps,
            drive_intake_lamps,
            dress_plaques,
            redecorate_boxes,
            dress_levers,
            swing_levers,
            ticker::dress,
            write_plaque_lines,
            ticker::refresh,
            redraw_sign_lines,
        ));
        schedule.initialize(&mut world).unwrap();
    }

    /// Every box but Medical's wears its own emblem, a full eleven-by-eleven
    /// grid of dots, and no two departments share one.
    #[test]
    fn every_supply_dock_box_has_its_own_emblem() {
        let mut seen = Vec::new();
        for department in Department::ALL {
            let Some(rows) = emblem(department) else {
                assert_eq!(department, Department::Medical, "{department:?} has no emblem");
                continue;
            };
            assert!(
                rows.iter()
                    .all(|row| row.len() == 11 && row.chars().all(|dot| matches!(dot, '#' | '.'))),
                "{department:?}'s emblem is not an 11x11 grid",
            );
            assert!(!seen.contains(&rows), "{department:?} copies another emblem");
            seen.push(rows);
        }
        assert_eq!(seen.len(), Department::ALL.len() - 1);
    }

    /// An empty mesh would cause a slab use-after-free error in Bevy.
    #[test]
    fn a_blank_line_has_no_mesh() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .add_systems(Update, redraw_sign_lines);
        for shown in ["", "BOTANY - LOW"] {
            app.world_mut().spawn((
                SignLine {
                    shown: shown.into(),
                    width: ticker::BOARD.x * 0.94,
                    tall: ticker::FOOTER_TALL,
                },
                Mesh3d::default(),
            ));
        }
        app.update();
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 1);
    }

    fn status(department: Department, supply: StockLevel, percent: u8) -> PublicDepartmentStatus {
        PublicDepartmentStatus {
            supply,
            supply_percent: Some(percent),
            takes_stock: true,
            ..PublicDepartmentStatus::empty(department)
        }
    }

    fn shelf(
        department: Department,
        stock: Vec<crate::utility_ai::StockReading>,
    ) -> PublicAidStatus {
        PublicAidStatus {
            department,
            state: None,
            claimed_label: None,
            stock,
            notice: None,
        }
    }

    fn reading(class: Remedy, level: StockLevel) -> crate::utility_ai::StockReading {
        crate::utility_ai::StockReading {
            class: Some(class),
            level,
            ..default()
        }
    }

    #[test]
    fn ticker_prioritizes_an_empty_shelf_without_a_delivery() {
        let security = shelf(
            Department::Security,
            vec![reading(Remedy::Restraint, StockLevel::Low)],
        );
        let mut fertilizer = reading(Remedy::Fertiliser, StockLevel::Out);
        fertilizer.incoming = chem_sim::Units::whole(10);
        let botany = shelf(
            Department::Botany,
            vec![fertilizer, reading(Remedy::Pesticide, StockLevel::Out)],
        );
        assert_eq!(
            ticker_priority([&botany, &security]),
            Some((Department::Botany, Remedy::Pesticide, StockLevel::Out))
        );
        assert_eq!(
            ticker_priority([
                &shelf(Department::Botany, vec![botany.stock[0].clone()]),
                &security
            ]),
            Some((Department::Security, Remedy::Restraint, StockLevel::Low))
        );
    }

    #[test]
    fn ticker_bars_use_on_hand_capacity_and_exclude_inbound_stock() {
        let mut later = reading(Remedy::Sealant, StockLevel::Stocked);
        later.later = true;
        later.capacity = Units::whole(25);
        later.remaining = Units::whole(20);
        let mut coolant = reading(Remedy::Coolant, StockLevel::Low);
        coolant.capacity = Units::whole(25);
        coolant.remaining = Units::whole(10);
        coolant.incoming = Units::whole(15);
        assert_eq!(ticker::fill_fraction(&[later, coolant]), Some(0.6));
        assert_eq!(ticker::fill_fraction(&[]), None);
    }

    #[test]
    fn ticker_footer_distinguishes_stock_data_nominal_and_restock() {
        assert_eq!(
            ticker::footer(None, false),
            ("AWAITING STOCK DATA".into(), None)
        );
        assert_eq!(
            ticker::footer(None, true),
            ("STATION NOMINAL".into(), Some(StockLevel::Stocked))
        );
        assert_eq!(
            ticker::footer(Some((Department::Engineering, Remedy::Coolant, StockLevel::Out)), true),
            ("RESTOCK REQUIRED - Engineering / Coolant".into(), Some(StockLevel::Out))
        );
        assert_eq!(
            ticker::footer(Some((Department::Engineering, Remedy::Coolant, StockLevel::Low)), true),
            ("RESTOCK ADVISORY - Engineering / Coolant".into(), Some(StockLevel::Low))
        );
    }

    /// Every sign line reads the right way up: its lettering starts at the
    /// left, its top row is above its bottom row, and it fits its sign.
    /// Falsified by asking `pixel_sign_text_mesh` for an area inside its own
    /// margin, which drew the plaques' lettering backwards and upside down.
    #[test]
    fn every_sign_line_reads_the_right_way_up_and_fits() {
        let longest_board = "RESTOCK REQUIRED - ENGINEERING / FIRE SUPPRESSANT";
        for (text, width, tall, sign) in [
            ("ENGINEERING", PLAQUE.x * 0.9, NAME_TALL, PLAQUE),
            ("COLLECTION PENDING", PLAQUE.x * 0.9, STATE_TALL, PLAQUE),
            (longest_board, ticker::BOARD.x * 0.88, ticker::FOOTER_TALL, ticker::BOARD),
            (
                "80%",
                ticker::BOARD.x / 7.0 * 0.91,
                0.071,
                ticker::BOARD,
            ),
        ] {
            let mesh = lettering(text, width, tall);
            let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("{text}: lettering has positions");
            };
            // The first quad is the first lit pixel of the first glyph.
            let first = positions[..4].iter().map(|p| p[0]).sum::<f32>() / 4.0;
            let (min_x, max_x) = positions
                .iter()
                .fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
            let (min_y, max_y) = positions
                .iter()
                .fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p[1]), hi.max(p[1])));
            let first_y = positions[..4].iter().map(|p| p[1]).sum::<f32>() / 4.0;
            assert!(first < 0.0, "{text}: starts on the right");
            assert!(first_y > 0.0, "{text}: upside down");
            assert!(max_y - min_y > tall * 0.4, "{text}: barely there");
            assert!(max_x - min_x <= sign.x, "{text}: wider than its sign");
            assert!(max_y - min_y <= sign.y, "{text}: taller than its sign");
        }
    }

    /// The seal never hides the light: a box waiting to be collected still
    /// lights its stock, and only its plaque says it is waiting.
    #[test]
    fn a_pending_pickup_is_its_own_line_and_the_light_keeps_the_reading() {
        let out = Stock::of(
            Department::Botany,
            Some(&status(Department::Botany, StockLevel::Out, 0)),
        );
        assert_eq!(plaque_line(out, true), "COLLECTION PENDING");
        assert_eq!(plaque_line(out, false), "DEPLETED");
        assert!(out.lamp().1 > Stock::Low.lamp().1, "out pulses faster than low");
        assert_eq!(Stock::Untaken.lamp().0, LinearRgba::BLACK);
    }

    /// A store that has not opened yet says so, rather than that it takes
    /// nothing: its box still accepts a useful bottle.
    #[test]
    fn an_offline_store_reads_standby() {
        let offline = PublicDepartmentStatus {
            takes_stock: false,
            ..PublicDepartmentStatus::empty(Department::Botany)
        };
        assert_eq!(Stock::of(Department::Botany, Some(&offline)).word(), "STANDBY");
        assert_eq!(
            Stock::of(Department::Engineering, None).word(),
            "STANDBY"
        );
    }
}
