//! What the lab shows about each department's stock, where the chemist is:
//!
//! - over every supply intake, a plaque with the department's name on its
//!   colour, and a line saying how its stock stands, or that a box is waiting
//!   to be collected;
//! - the intake's power light, lit by the same reading: steady while stocked,
//!   a slow amber pulse when low, a fast red one when out, dark while the
//!   department takes nothing from Chemistry;
//! - the Mixing Hall's supply board, naming the most pressing need and who
//!   else is short.
//!
//! Presentation only, run on every peer. Everything it reads replicates:
//! `IntakeDepartment`, `DonationSealed`, and the `PublicDepartmentStatus` and
//! `PublicAidStatus` rows. The light is the `__PowerLight` node in the
//! intake's GLB (`build_medical_intake.py`), found once the scene has spawned.

use bevy::prelude::*;

use super::tb::{pixel_sign_text_mesh, SupplyBoard, SIGN_TEXT_MARGIN};
use crate::machines::{DonationSealed, IntakeDepartment};
use crate::orders::Department;
use crate::utility_ai::{PublicAidStatus, PublicDepartmentStatus, StockLevel};

/// The plaque over a box, and where it hangs on the box's root: centred over
/// its top edge, flat to the wall behind it.
const PLAQUE: Vec2 = Vec2::new(1.0, 0.34);
const PLAQUE_AT: Vec3 = Vec3::new(0.0, 0.6, -0.15);
const PLAQUE_DEPTH: f32 = 0.04;
const BAND_HEIGHT: f32 = 0.05;
/// The supply board: wide enough for a department, its need and its room.
const BOARD: Vec2 = Vec2::new(2.6, 0.5);
const BOARD_DEPTH: f32 = 0.06;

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
            Stock::Out => "OUT",
            Stock::Low => "LOW",
            Stock::Stocked => "STOCKED",
            Stock::Unneeded => "NOT NEEDED YET",
            Stock::Untaken => "TAKES NO STOCK",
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
        "PICKUP PENDING"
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

/// How tall each line's lettering is: a plaque's department and state, and
/// the supply board's need and its "also" line.
const NAME_TALL: f32 = 0.1;
const STATE_TALL: f32 = 0.06;
const NEED_TALL: f32 = 0.14;
const ALSO_TALL: f32 = 0.08;

/// Lettering `tall` high and no wider than `width`, centred on the origin.
fn lettering(text: &str, width: f32, tall: f32) -> Mesh {
    pixel_sign_text_mesh(text, width + SIGN_TEXT_MARGIN.x, tall + SIGN_TEXT_MARGIN.y)
}

/// Which box a plaque line speaks for.
#[derive(Component)]
struct PlaqueOf(Entity);

/// Which of the supply board's two lines this is.
#[derive(Component)]
struct BoardLine(usize);

#[derive(Resource)]
struct SignAssets {
    plaque: Handle<Mesh>,
    band: Handle<Mesh>,
    board: Handle<Mesh>,
    backing: Handle<StandardMaterial>,
    lettering: Handle<StandardMaterial>,
}

pub(super) fn register(app: &mut App) {
    app.add_systems(OnEnter(crate::AppState::Playing), load_sign_assets)
        .add_systems(
            Update,
            (
                find_intake_lamps,
                drive_intake_lamps,
                dress_plaques,
                dress_boards,
                write_plaque_lines,
                write_board_lines,
                redraw_sign_lines,
            )
                .chain()
                .run_if(in_state(crate::AppState::Playing)),
        );
}

fn load_sign_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(SignAssets {
        plaque: meshes.add(Cuboid::new(PLAQUE.x, PLAQUE.y, PLAQUE_DEPTH)),
        band: meshes.add(Cuboid::new(PLAQUE.x, BAND_HEIGHT, PLAQUE_DEPTH * 0.5)),
        board: meshes.add(Cuboid::new(BOARD.x, BOARD.y, BOARD_DEPTH)),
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

/// Letters the supply board on both faces, its two lines kept current by
/// [`write_board_lines`].
fn dress_boards(
    mut commands: Commands,
    assets: Option<Res<SignAssets>>,
    boards: Query<Entity, (With<SupplyBoard>, Without<Dressed>)>,
) {
    let Some(assets) = assets else {
        return;
    };
    for board in &boards {
        let face = BOARD_DEPTH * 0.51;
        commands
            .entity(board)
            .insert((Dressed, Visibility::default()))
            .with_children(|parent| {
                parent.spawn((
                    Name::new("supply board"),
                    Mesh3d(assets.board.clone()),
                    MeshMaterial3d(assets.backing.clone()),
                ));
                for side in [Quat::IDENTITY, Quat::from_rotation_y(std::f32::consts::PI)] {
                    for (line, (y, tall)) in [(0.09, NEED_TALL), (-0.13, ALSO_TALL)]
                        .into_iter()
                        .enumerate()
                    {
                        parent.spawn((
                            BoardLine(line),
                            SignLine {
                                shown: String::new(),
                                width: BOARD.x * 0.94,
                                tall,
                            },
                            Mesh3d::default(),
                            MeshMaterial3d(assets.lettering.clone()),
                            Transform::from_translation(side * Vec3::new(0.0, y, face))
                                .with_rotation(side),
                        ));
                    }
                }
            });
    }
}

fn write_plaque_lines(
    intakes: Query<(&IntakeDepartment, Has<DonationSealed>)>,
    rows: Query<&PublicDepartmentStatus>,
    mut lines: Query<(&PlaqueOf, &mut SignLine)>,
) {
    for (of, mut line) in &mut lines {
        let Ok((department, sealed)) = intakes.get(of.0) else {
            continue;
        };
        let text = plaque_line(Stock::of(department.0, status_of(&rows, department.0)), sealed);
        if line.shown != text {
            line.shown = text.to_string();
        }
    }
}

fn write_board_lines(
    rows: Query<&PublicDepartmentStatus>,
    aid: Query<&PublicAidStatus>,
    mut lines: Query<(&BoardLine, &mut SignLine)>,
) {
    let statuses: Vec<PublicDepartmentStatus> = rows.iter().copied().collect();
    let shelves: Vec<&PublicAidStatus> = aid.iter().collect();
    let (first, second) = board_lines(&statuses, &shelves);
    for (which, mut line) in &mut lines {
        let text = if which.0 == 0 { &first } else { &second };
        if &line.shown != text {
            line.shown = text.clone();
        }
    }
}

/// The supply board's two lines: the most pressing need (out before low, in
/// the station's department order), what it takes and how much room it has;
/// then who else is short. A department short on a treatment shelf names
/// that shelf's class, as Medical always does.
fn board_lines(
    statuses: &[PublicDepartmentStatus],
    shelves: &[&PublicAidStatus],
) -> (String, String) {
    let mut short: Vec<(Stock, Department)> = Department::ALL
        .into_iter()
        .filter_map(|department| {
            let stock = Stock::of(
                department,
                statuses.iter().find(|s| s.department == department),
            );
            matches!(stock, Stock::Out | Stock::Low).then_some((stock, department))
        })
        .collect();
    short.sort_by_key(|(stock, _)| *stock);
    let Some(&(stock, department)) = short.first() else {
        return ("SUPPLIES STOCKED".into(), String::new());
    };
    let status = statuses.iter().find(|s| s.department == department);
    let short_shelf = shelves
        .iter()
        .find(|aid| aid.department == department)
        .and_then(|aid| aid.stock.iter().min_by_key(|reading| reading.level))
        .filter(|reading| status.is_some_and(|status| reading.level == status.supply));
    let what = if let Some(reading) = short_shelf {
        reading.injury.to_uppercase()
    } else if department == Department::Medical {
        String::new()
    } else {
        let class = crate::utility_ai::stock_classes(department)
            .first()
            .map_or("", |class| crate::utility_ai::class_name(*class));
        let room = status.and_then(|s| s.supply_percent).map(|percent| {
            (f32::from(100 - percent.min(100)) / 100.0 / crate::utility_ai::STOCK_PER_UNIT).floor()
                as u32
        });
        match room {
            Some(room) => format!("{} - ROOM {room}U", class.to_uppercase()),
            None => class.to_uppercase(),
        }
    };
    let first = [department.label().to_uppercase(), stock.word().into(), what]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" - ");
    let others: Vec<String> = short[1..]
        .iter()
        .map(|(stock, department)| format!("{} {}", department.label().to_uppercase(), stock.word()))
        .collect();
    let second = if others.is_empty() {
        String::new()
    } else {
        format!("ALSO {}", others.join(" - "))
    };
    (first, second)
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
            dress_boards,
            write_plaque_lines,
            write_board_lines,
            redraw_sign_lines,
        ));
        schedule.initialize(&mut world).unwrap();
    }

    /// The board's "also" line is blank most of the time. Falsified by
    /// giving it an empty mesh, which Bevy logs as a slab use-after-free.
    #[test]
    fn a_blank_line_has_no_mesh() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .add_systems(Update, redraw_sign_lines);
        for shown in ["", "BOTANY - LOW"] {
            app.world_mut().spawn((
                SignLine {
                    shown: shown.into(),
                    width: BOARD.x * 0.94,
                    tall: ALSO_TALL,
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

    /// Out outranks low, and the board says what it takes and how much will
    /// fit: everything the chemist needs to choose a batch from the bench.
    #[test]
    fn the_board_names_the_most_pressing_need_then_who_else_is_short() {
        let statuses = [
            status(Department::Security, StockLevel::Low, 20),
            status(Department::Botany, StockLevel::Out, 2),
            status(Department::Cargo, StockLevel::Stocked, 90),
        ];
        let (first, second) = board_lines(&statuses, &[]);
        assert_eq!(first, "BOTANY - OUT - FERTILISER - ROOM 24U");
        assert_eq!(second, "ALSO SECURITY LOW");
    }

    /// A department short on a treatment shelf, not its reserve, names the
    /// shelf. Falsified by naming the tank while it is pesticide that is out.
    #[test]
    fn a_short_shelf_names_its_class() {
        let botany = PublicAidStatus {
            department: Department::Botany,
            state: None,
            claimed_label: None,
            stock: vec![crate::utility_ai::StockReading {
                injury: "Pesticide".into(),
                level: StockLevel::Out,
                doses: 0,
                remaining: chem_sim::Units::ZERO,
                partial: chem_sim::Units::ZERO,
                incoming: chem_sim::Units::ZERO,
                shared: false,
            }],
            notice: None,
        };
        let statuses = [status(Department::Botany, StockLevel::Out, 80)];
        assert_eq!(board_lines(&statuses, &[&botany]).0, "BOTANY - OUT - PESTICIDE");
    }

    #[test]
    fn a_department_that_takes_no_stock_never_reaches_the_board() {
        let untaken = PublicDepartmentStatus {
            supply: StockLevel::Out,
            supply_percent: Some(0),
            takes_stock: false,
            ..PublicDepartmentStatus::empty(Department::Engineering)
        };
        assert_eq!(board_lines(&[untaken], &[]).0, "SUPPLIES STOCKED");
    }

    /// Every sign line reads the right way up: its lettering starts at the
    /// left, its top row is above its bottom row, and it fits its sign.
    /// Falsified by asking `pixel_sign_text_mesh` for an area inside its own
    /// margin, which drew the plaques' lettering backwards and upside down.
    #[test]
    fn every_sign_line_reads_the_right_way_up_and_fits() {
        let longest_board = "ENGINEERING - OUT - SUPPRESSANT - ROOM 25U";
        for (text, width, tall, sign) in [
            ("ENGINEERING", PLAQUE.x * 0.9, NAME_TALL, PLAQUE),
            ("PICKUP PENDING", PLAQUE.x * 0.9, STATE_TALL, PLAQUE),
            (longest_board, BOARD.x * 0.94, NEED_TALL, BOARD),
            ("ALSO SECURITY LOW - MEDICAL OUT", BOARD.x * 0.94, ALSO_TALL, BOARD),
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
        assert_eq!(plaque_line(out, true), "PICKUP PENDING");
        assert_eq!(plaque_line(out, false), "OUT");
        assert!(out.lamp().1 > Stock::Low.lamp().1, "out pulses faster than low");
        assert_eq!(Stock::Untaken.lamp().0, LinearRgba::BLACK);
    }

    /// A store that has not opened yet says so, rather than that it takes
    /// nothing: its box still accepts a useful bottle.
    #[test]
    fn an_offline_store_reads_not_needed_yet_and_a_stockless_one_takes_none() {
        let offline = PublicDepartmentStatus {
            takes_stock: false,
            ..PublicDepartmentStatus::empty(Department::Botany)
        };
        assert_eq!(Stock::of(Department::Botany, Some(&offline)).word(), "NOT NEEDED YET");
        assert_eq!(
            Stock::of(Department::Engineering, None).word(),
            "TAKES NO STOCK"
        );
    }
}
