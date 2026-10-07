//! Local articulated bodies. World-space particles keep gravity/contact independent
//! of bone axes; the rig is fitted to them after Bevy evaluates its animations.
use bevy::prelude::*;

const STEP: f32 = 1.0 / 120.0;
const ITERATIONS: usize = 10;
const GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

// Parent first, including the small joints so hands/feet and their sockets follow.
const BONES: [&str; 23] = [
    "pelvis",
    "spine",
    "chest",
    "neck",
    "head",
    "clavicle.L",
    "upper_arm.L",
    "forearm.L",
    "wrist.L",
    "hand.L",
    "clavicle.R",
    "upper_arm.R",
    "forearm.R",
    "wrist.R",
    "hand.R",
    "thigh.L",
    "shin.L",
    "ankle.L",
    "foot.L",
    "thigh.R",
    "shin.R",
    "ankle.R",
    "foot.R",
];

#[derive(Clone)]
struct Point {
    at: Vec3,
    previous: Vec3,
    radius: f32,
    inverse_mass: f32,
}

#[derive(Clone)]
struct Link {
    a: usize,
    b: usize,
    min: f32,
    max: f32,
}

#[derive(Clone)]
struct Bone {
    entity: Entity,
    parent: Entity,
    parent_index: Option<usize>,
    aim: usize,
    initial: Transform,
    direction: Vec3,
}

#[derive(Clone)]
pub(super) struct PhysicsRagdoll {
    points: Vec<Point>,
    bones: Vec<Bone>,
    links: Vec<Link>,
    remainder: f32,
    quiet: f32,
    sleeping: bool,
    anchor: Vec3,
    floor: f32,
    last_root: Vec3,
}

#[derive(Clone, Copy)]
pub(super) struct Obstacle {
    pub min: Vec3,
    pub max: Vec3,
}

impl PhysicsRagdoll {
    pub(super) fn capture(
        rig: Entity,
        seed: u64,
        velocity: Vec3,
        children: &Query<&Children>,
        names: &Query<&Name>,
        parents: &Query<&ChildOf>,
        globals: &Query<&GlobalTransform>,
    ) -> Option<Self> {
        let descendants: Vec<_> = children.iter_descendants(rig).collect();
        let mut entries = Vec::new();
        for name in BONES {
            let entity = descendants
                .iter()
                .copied()
                .find(|&e| names.get(e).is_ok_and(|n| n.as_str() == name))?;
            entries.push((
                entity,
                parents.get(entity).ok()?.parent(),
                globals.get(entity).ok()?.compute_transform(),
            ));
        }
        let root = globals.get(entries[0].1).ok()?.translation();
        // A scene's new GlobalTransforms are identity until propagation.
        // Capturing them would permanently collapse all joint lengths to zero.
        if entries[0].2.translation.distance(entries[1].2.translation) < 0.01 {
            return None;
        }
        let mut points = Vec::new();
        for (i, (_, _, at)) in entries.iter().enumerate() {
            let radius = match i {
                0..=2 => 0.12,
                4 => 0.13,
                6 | 11 | 15 | 19 => 0.075,
                _ => 0.055,
            };
            // Torso gets a backward toppling impulse, with small per-body
            // sideways variation. Distal parts lag/flail from their own inertia.
            let height = (at.translation.y - root.y + 0.9).max(0.0);
            let backward = entries[0].2.rotation * Vec3::NEG_Z;
            let drift = velocity.clamp_length_max(3.0)
                + backward * (0.25 + height * 1.1)
                + Vec3::new(
                    super::noise(seed, i as u64 + 50),
                    0.0,
                    super::noise(seed, i as u64 + 90),
                ) * 0.16;
            points.push(Point {
                at: at.translation,
                previous: at.translation - drift * STEP,
                radius,
                inverse_mass: if i <= 2 { 0.3 } else { 1.0 },
            });
        }
        let mut bones = Vec::new();
        let mut links = Vec::new();
        for (i, &(entity, parent, initial)) in entries.iter().enumerate() {
            let parent_index = entries.iter().position(|e| e.0 == parent);
            if let Some(p) = parent_index {
                let length = points[p].at.distance(points[i].at);
                links.push(Link {
                    a: p,
                    b: i,
                    min: length,
                    max: length,
                });
            }
            let aim = if let Some(child) = entries.iter().position(|e| e.1 == entity) {
                child
            } else {
                // Leaf collision points cover the head, palms and toes too.
                let length = match i {
                    4 => 0.27,
                    9 | 14 => 0.15,
                    _ => 0.14,
                };
                let at = initial.transform_point(Vec3::Y * length);
                let previous = at + points[i].previous - points[i].at;
                points.push(Point {
                    at,
                    previous,
                    radius: if i == 4 { 0.13 } else { 0.055 },
                    inverse_mass: 1.0,
                });
                let tip = points.len() - 1;
                let length = points[i].at.distance(at);
                links.push(Link {
                    a: i,
                    b: tip,
                    min: length,
                    max: length,
                });
                tip
            };
            bones.push(Bone {
                entity,
                parent,
                parent_index,
                aim,
                initial,
                direction: (points[aim].at - points[i].at).normalize_or_zero(),
            });
        }
        // Triangulate the torso/hip girdle rather than letting a chain of
        // unconstrained sticks crumple. Arms and legs remain freely articulated.
        for (a, b) in [
            (0, 2),
            (0, 3),
            (2, 6),
            (2, 11),
            (6, 11),
            (0, 6),
            (0, 11),
            (15, 19),
            (2, 15),
            (2, 19),
        ] {
            let length = points[a].at.distance(points[b].at);
            links.push(Link {
                a,
                b,
                min: length,
                max: length,
            });
        }
        // Limit folding at neck, elbows and knees. Endpoint distances encode
        // bend limits without forcing the arms back to an authored pose.
        for (a, joint, b, bend) in [
            (2, 3, 4, 0.65_f32),
            (6, 7, 8, 0.18),
            (11, 12, 13, 0.18),
            (15, 16, 17, 0.25),
            (19, 20, 21, 0.25),
        ] {
            let reach =
                points[a].at.distance(points[joint].at) + points[joint].at.distance(points[b].at);
            links.push(Link {
                a,
                b,
                min: reach * bend,
                max: reach * 0.995,
            });
        }
        // Distal limbs should not pass through the torso or each other.
        // Skip neighbors and naturally overlapping joint spheres.
        for a in 0..points.len() {
            for b in (a + 1)..points.len() {
                let clearance = (points[a].radius + points[b].radius) * 0.85;
                if points[a].at.distance(points[b].at) > clearance * 1.15
                    && !links
                        .iter()
                        .any(|l| l.a == a && l.b == b || l.a == b && l.b == a)
                {
                    links.push(Link {
                        a,
                        b,
                        min: clearance,
                        max: f32::INFINITY,
                    });
                }
            }
        }
        Some(Self {
            points,
            bones,
            links,
            remainder: 0.0,
            quiet: 0.0,
            sleeping: false,
            anchor: root,
            floor: root.y - crate::crew::BODY_OFFSET,
            last_root: root,
        })
    }

    pub(super) fn advance(
        &mut self,
        dt: f32,
        root: Vec3,
        obstacles: &[Obstacle],
        areas: Option<&crate::lab::WalkableAreas>,
    ) {
        // A retrieval/teleport carries the visual with its gameplay body.
        // Translate both samples together: adding another velocity here
        // injects energy every frame and can repeatedly launch the body.
        let shift = root - self.last_root;
        if shift.length_squared() > 0.000001 {
            for p in &mut self.points {
                p.at += shift;
                p.previous += shift;
            }
            self.anchor += shift;
            self.floor += shift.y;
            self.sleeping = false;
            self.quiet = 0.0;
        }
        self.last_root = root;
        // Still solve contacts for sleepers: opening/closing doors can move
        // their supports, so a vanished support must let the body fall again.
        if self.sleeping {
            let moved = self.points.iter().any(|p| {
                let mut at = p.at;
                let floor = self.floor_at(at, areas);
                contact_position(&mut at, p.radius, floor, obstacles);
                at.distance_squared(p.at) > 0.000001
            });
            let supports = self
                .points
                .iter()
                .filter(|p| supported(p.at, p.radius, self.floor_at(p.at, areas), obstacles))
                .count();
            if !moved && supports >= 3 {
                return;
            }
            self.sleeping = false;
            self.quiet = 0.0;
        }
        // Fixed substeps consume elapsed time, including ordinary low FPS.
        // Bound only extreme stalls, avoiding a spiral after debugger pauses.
        self.remainder += dt.clamp(0.0, 0.25);
        while self.remainder + 1e-6 >= STEP {
            self.remainder = (self.remainder - STEP).max(0.0);
            self.step(obstacles, areas);
        }
    }

    pub(super) fn anchor_to_body(&mut self, position: Vec3, floor: f32) {
        self.anchor = position;
        self.last_root = position;
        self.floor = floor;
    }

    fn floor_at(&self, at: Vec3, areas: Option<&crate::lab::WalkableAreas>) -> f32 {
        areas
            .and_then(|areas| {
                areas
                    .regions()
                    .iter()
                    .filter(|r| r.bounds.holds(at))
                    // Use the collapse's deck, not an overlapping upper/lower floor.
                    .map(|r| r.floor_at(at))
                    .filter(|y| (*y - self.floor).abs() < 0.65)
                    .min_by(|a, b| (a - self.floor).abs().total_cmp(&(b - self.floor).abs()))
            })
            .unwrap_or(self.floor)
    }

    fn step(&mut self, obstacles: &[Obstacle], areas: Option<&crate::lab::WalkableAreas>) {
        let old: Vec<_> = self.points.iter().map(|p| p.at).collect();
        let incoming: Vec<_> = self.points.iter().map(|p| p.at - p.previous).collect();
        for p in &mut self.points {
            let velocity = (p.at - p.previous) * 0.997;
            p.previous = p.at;
            p.at += velocity + GRAVITY * STEP * STEP;
        }
        for _ in 0..ITERATIONS {
            for link in &self.links {
                let a = &self.points[link.a];
                let b = &self.points[link.b];
                let delta = b.at - a.at;
                let length = delta.length();
                if length < 1e-6 {
                    continue;
                }
                let correction = delta * (1.0 - length.clamp(link.min, link.max) / length);
                let weight = a.inverse_mass / (a.inverse_mass + b.inverse_mass);
                self.points[link.a].at += correction * weight;
                self.points[link.b].at -= correction * (1.0 - weight);
            }
            // Joint spheres alone let a long forearm straddle a narrow
            // fixture. Sample each bone's span as a small capsule too.
            for (a, bone) in self.bones.iter().enumerate() {
                let b = bone.aim;
                let radius = self.points[a].radius.min(self.points[b].radius);
                for t in [0.25, 0.5, 0.75] {
                    let at = self.points[a].at.lerp(self.points[b].at, t);
                    let mut projected = at;
                    let floor = self.floor_at(at, areas);
                    contact_position(&mut projected, radius, floor, obstacles);
                    let correction = projected - at;
                    let wa = self.points[a].inverse_mass * (1.0 - t);
                    let wb = self.points[b].inverse_mass * t;
                    let total = wa * (1.0 - t) + wb * t;
                    self.points[a].at += correction * wa / total;
                    self.points[b].at += correction * wb / total;
                }
            }
            // Keep local presentation within reach of the replicated body.
            let offset = (self.points[0].at - self.anchor).with_y(0.0);
            let correction = offset - offset.clamp_length_max(0.9);
            for i in 0..self.points.len() {
                self.points[i].at -= correction;
                let floor = self.floor_at(self.points[i].at, areas);
                let p = &mut self.points[i];
                contact_position(&mut p.at, p.radius, floor, obstacles);
            }
        }
        let mut speed: f32 = 0.0;
        let mut contacts = 0;
        for (i, before) in old.iter().enumerate() {
            let floor = self.floor_at(self.points[i].at, areas);
            let p = &mut self.points[i];
            let mut velocity = p.at - *before;
            // Contact impulses come from actual impact speed, not a timer.
            let mut projected = p.at;
            projected.y -= 0.002;
            let normal = contact_position(&mut projected, p.radius, floor, obstacles);
            if normal != Vec3::ZERO {
                contacts += 1;
                let incoming = incoming[i].dot(normal);
                let normal_speed = velocity.dot(normal);
                let tangent = velocity - normal * normal_speed;
                velocity = tangent * 0.82 + normal * normal_speed.max(0.0);
                if incoming < -0.012 {
                    velocity += normal * (-incoming * 0.18);
                }
            }
            p.previous = p.at - velocity;
            speed = speed.max(velocity.length() / STEP);
        }
        if contacts >= 3 && speed < 0.055 {
            self.quiet += STEP;
        } else {
            self.quiet = 0.0;
        }
        if self.quiet > 0.65 {
            self.sleeping = true;
            for p in &mut self.points {
                p.previous = p.at;
            }
        }
    }

    pub(super) fn apply(&self, parents: &Query<&ChildOf>, transforms: &mut Query<&mut Transform>) {
        let mut worlds: Vec<Transform> = Vec::with_capacity(self.bones.len());
        let mut applied: Vec<bevy::math::Affine3A> = Vec::with_capacity(self.bones.len());
        for (i, bone) in self.bones.iter().enumerate() {
            let direction = (self.points[bone.aim].at - self.points[i].at).normalize_or_zero();
            let inherited = bone
                .parent_index
                .map(|p| worlds[p].rotation * self.bones[p].initial.rotation.inverse())
                .unwrap_or(Quat::IDENTITY);
            let reference_direction = inherited * bone.direction;
            let rotation = if direction == Vec3::ZERO || bone.direction == Vec3::ZERO {
                bone.initial.rotation
            } else {
                Quat::from_rotation_arc(reference_direction, direction)
                    * inherited
                    * bone.initial.rotation
            };
            let world = Transform::from_translation(self.points[i].at)
                .with_rotation(rotation)
                .with_scale(bone.initial.scale);
            let parent = match bone.parent_index {
                Some(p) => applied[p],
                // Globals still contain the previous frame's cosmetic pose.
                // Use current locals so this frame's bob/roll cannot lift the
                // rendered body above its solved world-space joints.
                None => match current_world(bone.parent, parents, transforms) {
                    Some(at) => at,
                    None => return,
                },
            };
            let Ok(mut at) = transforms.get_mut(bone.entity) else {
                return;
            };
            let local = parent.inverse() * world.compute_affine();
            *at = Transform::from_matrix(Mat4::from(local));
            // Nonuniform cosmetic scale introduces shear. A local Transform
            // approximates that shear, so fit each child against the parent's
            // actual composed matrix, keeping every rendered joint in place.
            applied.push(parent * at.compute_affine());
            worlds.push(world);
        }
    }

    pub(super) fn rest_translations(&self) -> Vec<(Entity, Vec3)> {
        self.bones
            .iter()
            .filter_map(|bone| {
                let parent = bone.parent_index?;
                Some((
                    bone.entity,
                    self.bones[parent]
                        .initial
                        .compute_affine()
                        .inverse()
                        .transform_point3(bone.initial.translation),
                ))
            })
            .collect()
    }
}

fn current_world(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    transforms: &Query<&mut Transform>,
) -> Option<bevy::math::Affine3A> {
    let mut world = transforms.get(entity).ok()?.compute_affine();
    while let Ok(parent) = parents.get(entity) {
        entity = parent.parent();
        world = transforms.get(entity).ok()?.compute_affine() * world;
    }
    Some(world)
}

fn supported(at: Vec3, radius: f32, floor: f32, obstacles: &[Obstacle]) -> bool {
    // Sleep checks are whole-body below; airborne limbs need not be supported.
    at.y - radius <= floor + 0.005
        || obstacles.iter().any(|o| {
            at.x >= o.min.x - radius
                && at.x <= o.max.x + radius
                && at.z >= o.min.z - radius
                && at.z <= o.max.z + radius
                && (at.y - radius - o.max.y).abs() < 0.005
        })
}

/// Project a sphere outside boxes and above its deck; return the contact normal.
fn contact_position(at: &mut Vec3, radius: f32, floor: f32, obstacles: &[Obstacle]) -> Vec3 {
    let mut normal = Vec3::ZERO;
    if at.y < floor + radius {
        at.y = floor + radius;
        normal = Vec3::Y;
    }
    for o in obstacles {
        let nearest = at.clamp(o.min, o.max);
        let delta = *at - nearest;
        let distance = delta.length();
        if distance >= radius {
            continue;
        }
        if distance > 1e-6 {
            normal = delta / distance;
            *at += normal * (radius - distance);
        } else {
            let candidates = [
                (at.x - o.min.x, Vec3::NEG_X),
                (o.max.x - at.x, Vec3::X),
                (at.y - o.min.y, Vec3::NEG_Y),
                (o.max.y - at.y, Vec3::Y),
                (at.z - o.min.z, Vec3::NEG_Z),
                (o.max.z - at.z, Vec3::Z),
            ];
            let &(depth, axis) = candidates
                .iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap();
            normal = axis;
            *at += axis * (depth + radius);
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    fn fixture(velocity: Vec3) -> (App, Entity, PhysicsRagdoll) {
        fixture_from_asset(
            velocity,
            include_bytes!("../../assets/3dassets/glb/first_char_player.glb"),
        )
    }

    fn fixture_from_asset(velocity: Vec3, asset: &[u8]) -> (App, Entity, PhysicsRagdoll) {
        let mut app = App::new();
        app.init_resource::<Time>().add_plugins(TransformPlugin);
        let root = app
            .world_mut()
            .spawn((
                Transform::from_xyz(2.0, 4.93, 3.0),
                GlobalTransform::default(),
            ))
            .id();
        // Use the shipped rig, including Blender/glTF bone axes and offsets.
        // An invented skeleton would miss exactly the old wrong-axis bug.
        let gltf = gltf::Gltf::from_slice(asset).unwrap();
        fn spawn(world: &mut World, node: gltf::Node, parent: Entity, rig: &mut Option<Entity>) {
            let (translation, rotation, scale) = node.transform().decomposed();
            let entity = world
                .spawn((
                    Name::new(node.name().unwrap_or("").to_owned()),
                    Transform {
                        translation: Vec3::from_array(translation),
                        rotation: Quat::from_array(rotation),
                        scale: Vec3::from_array(scale),
                    },
                    GlobalTransform::default(),
                    ChildOf(parent),
                ))
                .id();
            if node.name() == Some("CharacterRig") {
                *rig = Some(entity);
            }
            for child in node.children() {
                spawn(world, child, entity, rig);
            }
        }
        let mut rig = None;
        for node in gltf.default_scene().unwrap().nodes() {
            spawn(app.world_mut(), node, root, &mut rig);
        }
        app.update();
        let rig = rig.unwrap();
        let solver = app
            .world_mut()
            .run_system_once(
                move |children: Query<&Children>,
                      names: Query<&Name>,
                      parents: Query<&ChildOf>,
                      globals: Query<&GlobalTransform>| {
                    PhysicsRagdoll::capture(
                        rig, 12345, velocity, &children, &names, &parents, &globals,
                    )
                },
            )
            .unwrap()
            .expect("all shipped joints must be captured");
        (app, rig, solver)
    }

    fn settle(solver: &mut PhysicsRagdoll, hz: f32, obstacles: &[Obstacle]) {
        let root = solver.last_root;
        for _ in 0..(hz * 8.0) as usize {
            solver.advance(1.0 / hz, root, obstacles, None);
        }
    }

    #[test]
    fn every_new_npc_rig_lands_on_the_deck_after_a_blast_shove() {
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push_surface(
            crate::lab::Bounds {
                min_x: -10.0,
                max_x: 10.0,
                min_z: -10.0,
                max_z: 10.0,
            },
            None,
            None,
            crate::lab::FloorProfile::Flat(4.0),
        );
        for species in [
            "human_masculine",
            "human_feminine",
            "brine",
            "veil",
            "cairn",
            "loop",
        ] {
            let path = format!(
                "{}/assets/3dassets/glb/npc_crew_{species}.glb",
                env!("CARGO_MANIFEST_DIR")
            );
            let (_, _, mut doll) = fixture_from_asset(Vec3::Z * 3.0, &std::fs::read(path).unwrap());
            let root = crate::player::resolve_forced_body_position(
                doll.last_root,
                Vec3::Z,
                crate::crew::BODY_OFFSET,
                std::iter::empty::<(&Transform, &crate::lab::Solid)>(),
                Some(&areas),
            );
            doll.advance(0.0, root, &[], Some(&areas));
            doll.anchor_to_body(root, root.y - crate::crew::BODY_OFFSET);
            for _ in 0..180 {
                doll.advance(1.0 / 60.0, root, &[], Some(&areas));
            }
            assert!(
                doll.points[0].at.y < 4.35 && doll.points[4].at.y < 4.45,
                "{species} landed above the deck: pelvis={}, head={}",
                doll.points[0].at,
                doll.points[4].at
            );
        }
    }

    #[test]
    fn shipped_rig_falls_on_its_deck_without_stretching_or_exploding() {
        let (_, _, mut solver) = fixture(Vec3::X * 2.0);
        let initial_head = solver.points[4].at.y;
        settle(&mut solver, 60.0, &[]);
        assert!(solver.points[4].at.y < initial_head - 0.5);
        for p in &solver.points {
            assert!(p.at.is_finite());
            assert!(
                p.at.y >= solver.floor + p.radius - 0.001,
                "floor penetration"
            );
        }
        for link in &solver.links {
            let distance = solver.points[link.a].at.distance(solver.points[link.b].at);
            assert!(
                distance >= link.min - 0.045 && distance <= link.max + 0.045,
                "constraint {} {} length {distance} outside {}..{}",
                link.a,
                link.b,
                link.min,
                link.max
            );
        }
        assert!(
            solver.sleeping,
            "a settled body should stop spending solver time"
        );
    }

    #[test]
    fn fall_is_independent_of_render_rate_and_survives_a_hitch() {
        let (_, _, mut slow) = fixture(Vec3::ZERO);
        let (_, _, mut fast) = fixture(Vec3::ZERO);
        settle(&mut slow, 20.0, &[]);
        settle(&mut fast, 144.0, &[]);
        for (a, b) in slow.points.iter().zip(&fast.points) {
            assert!(a.at.distance(b.at) < 0.005, "render rate changed the fall");
        }
        fast.advance(2.0, fast.last_root, &[], None);
        assert!(fast.points.iter().all(|p| p.at.is_finite()));
    }

    #[test]
    fn walls_stop_joints_and_teleports_carry_the_local_body() {
        let (_, _, mut solver) = fixture(Vec3::X * 3.0);
        let wall = Obstacle {
            min: Vec3::new(2.5, 3.9, 0.0),
            max: Vec3::new(2.7, 7.0, 6.0),
        };
        settle(&mut solver, 60.0, &[wall]);
        for p in &solver.points {
            assert!(
                p.at.x <= wall.min.x - p.radius + 0.002,
                "joint went through wall: {}",
                p.at.x
            );
        }
        let old: Vec<_> = solver.points.iter().map(|p| p.at).collect();
        let shift = Vec3::new(10.0, -4.0, 0.0);
        solver.advance(0.0, solver.last_root + shift, &[], None);
        for (p, old) in solver.points.iter().zip(old) {
            assert!(p.at.distance(old + shift) < 0.001);
        }
        assert!((solver.floor - 0.0).abs() < 0.001);
    }

    #[test]
    fn presentation_fits_the_simulated_joints_and_recovers() {
        let (mut app, rig, mut solver) = fixture(Vec3::ZERO);
        settle(&mut solver, 60.0, &[]);
        let expected: Vec<_> = solver
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| (b.entity, solver.points[i].at))
            .collect();
        app.world_mut()
            .entity_mut(rig)
            .insert(super::super::Ragdoll {
                physics: Some(solver),
                ..default()
            });
        app.add_systems(
            PostUpdate,
            super::super::flop_ragdolls.before(bevy::transform::TransformSystems::Propagate),
        );
        app.update();
        for (bone, at) in expected {
            assert!(
                app.world()
                    .get::<GlobalTransform>(bone)
                    .unwrap()
                    .translation()
                    .distance(at)
                    < 0.001,
                "bone hierarchy failed to reproduce the solved joint"
            );
        }
        app.world_mut()
            .run_system_once(move |mut commands: Commands| {
                super::super::update_ragdoll(
                    &mut commands,
                    rig,
                    super::super::CharacterAnimation::Collapsed,
                    super::super::CharacterAnimation::Idle,
                    Vec3::ZERO,
                    None,
                );
            })
            .unwrap();
        assert!(
            app.world().get::<super::super::Ragdoll>(rig).is_some(),
            "wake must blend out"
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.6));
        app.update();
        assert!(app.world().get::<super::super::Ragdoll>(rig).is_none());
    }

    #[test]
    fn public_loop_bodies_reach_the_authored_deck() {
        let (_, _, template) = fixture(Vec3::ZERO);
        let areas = crate::lab::tb_map::authored_walkable_areas();
        let obstacles: Vec<_> = crate::lab::tb_map::authored_solid_colliders()
            .into_iter()
            .map(|(center, half)| Obstacle {
                min: center - half,
                max: center + half,
            })
            .collect();
        let mut checked = 0;
        for region in areas
            .regions()
            .iter()
            .filter(|r| r.room.as_deref() == Some("Public Loop"))
        {
            let bounds = region.bounds;
            for tx in [0.1, 0.5, 0.9] {
                for tz in [0.1, 0.5, 0.9] {
                    let mut at = Vec3::new(
                        bounds.min_x.lerp(bounds.max_x, tx),
                        0.0,
                        bounds.min_z.lerp(bounds.max_z, tz),
                    );
                    at.y = region.floor_at(at);
                    // Start on open walking space, with the same clearance as
                    // the ordinary crew navigation footprint.
                    if obstacles.iter().any(|o| {
                        at.y + 1.7 > o.min.y
                            && at.y < o.max.y
                            && at.x > o.min.x - 0.3
                            && at.x < o.max.x + 0.3
                            && at.z > o.min.z - 0.3
                            && at.z < o.max.z + 0.3
                    }) {
                        continue;
                    }
                    let mut doll = template.clone();
                    let root = at + Vec3::Y * crate::crew::BODY_OFFSET;
                    doll.advance(0.0, root, &[], Some(&areas));
                    let nearby: Vec<_> = obstacles
                        .iter()
                        .copied()
                        .filter(|o| root.clamp(o.min, o.max).distance_squared(root) < 9.0)
                        .collect();
                    for _ in 0..600 {
                        doll.advance(1.0 / 60.0, root, &nearby, Some(&areas));
                    }
                    let pelvis = doll.points[0].at;
                    let head = doll.points[4].at;
                    assert!(
                        pelvis.y < at.y + 0.35 && head.y < at.y + 0.45,
                        "suspended at {at}: pelvis={pelvis}, head={head}, sleep={}",
                        doll.sleeping
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 10, "the real corridor must be exercised");
    }

    #[test]
    fn falling_toward_a_wall_still_reaches_the_floor() {
        let (_, _, template) = fixture(Vec3::ZERO);
        let wall = Obstacle {
            min: Vec3::new(2.4, 3.9, 0.0),
            max: Vec3::new(2.6, 7.0, 6.0),
        };
        for yaw in [0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0] {
            let mut doll = template.clone();
            let rotation = Quat::from_rotation_y(yaw);
            for p in &mut doll.points {
                p.at = doll.anchor + rotation * (p.at - doll.anchor);
                p.previous = doll.anchor + rotation * (p.previous - doll.anchor);
            }
            settle(&mut doll, 60.0, &[wall]);
            assert!(
                doll.points[0].at.y < doll.floor + 0.35 && doll.points[4].at.y < doll.floor + 0.45,
                "wall supported the body at yaw={yaw}: pelvis={}, head={}",
                doll.points[0].at,
                doll.points[4].at
            );
        }
    }

    #[test]
    fn cosmetic_bob_roll_and_scale_cannot_lift_a_grounded_body() {
        let (mut app, rig, mut solver) = fixture(Vec3::ZERO);
        settle(&mut solver, 60.0, &[]);
        let head = solver.bones[4].entity;
        let model = app.world().get::<ChildOf>(rig).unwrap().parent();
        let gameplay_pose = *app.world().get::<Transform>(model).unwrap();
        let owner = app
            .world_mut()
            .spawn((gameplay_pose, GlobalTransform::default()))
            .id();
        app.world_mut()
            .entity_mut(model)
            .insert((Transform::IDENTITY, ChildOf(owner)));
        solver.anchor_to_body(gameplay_pose.translation, 4.0);
        app.world_mut()
            .entity_mut(rig)
            .insert(super::super::Ragdoll {
                physics: Some(solver),
                body: Some((owner, crate::crew::BODY_OFFSET)),
                ..default()
            });
        app.add_systems(
            PostUpdate,
            super::super::flop_ragdolls.before(bevy::transform::TransformSystems::Propagate),
        );
        for frame in 0..600 {
            let t = frame as f32 / 60.0;
            *app.world_mut().get_mut::<Transform>(model).unwrap() = Transform::from_xyz(
                (t * 9.0).sin() * 0.015,
                (t * 10.0).sin().abs() * 0.03,
                (t * 11.0).cos() * 0.015,
            )
            .with_rotation(Quat::from_rotation_z((t * 1.4).sin() * 0.12))
            .with_scale(Vec3::new(1.0 + (t * 3.0).sin() * 0.1, 1.0, 1.0));
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
            app.update();
            let doll = app.world().get::<super::super::Ragdoll>(rig).unwrap();
            let physics = doll.physics.as_ref().unwrap();
            assert!(
                (physics.floor - 4.0).abs() < 0.001,
                "cosmetics moved the deck"
            );
            assert!(
                physics.points[0].at.y < 4.2,
                "cosmetics relaunched the body"
            );
            let rendered_head = app
                .world()
                .get::<GlobalTransform>(head)
                .unwrap()
                .translation();
            assert!(
                rendered_head.distance(physics.points[4].at) < 0.001,
                "current cosmetic transforms displaced the rendered head: {rendered_head}"
            );
        }
    }
}
