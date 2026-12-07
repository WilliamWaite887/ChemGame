//! Service sanitation: observed dirt becomes ordinary, exclusive utility work.
//! Residue is replicated world state; cleaning never deletes live Blob tissue.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use super::jobs::{
    JobBoard, JobCapability, JobDomain, JobTicket, JobTicketId, JobTicketState, NpcJobProfile,
};
use super::{
    stable_text_key, ActionResult, ActionTarget, ConsequenceFailure, ConsequenceResult, Normalized,
    ReservationKey, UtilityActionId, UtilityActionResolved, UtilityAgent, UtilityAiSet,
    UtilityBucket, UtilityConsequenceLedger, UtilityConsequenceResolved,
};
use crate::chem_world::ChemicalPuddle;
use crate::containers::{Container, ContainerKind, HeldBy};
use crate::crew::CrewMember;
use crate::lab::{Solid, WalkableAreas};

pub const CLEAN_FLOOR_CAPABILITY: &str = "service.clean_floor";
pub const CLEAN_FLOOR_KIND: &str = "service.clean_floor";
const MAX_CLEANUP_JOBS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResidueKind {
    BurnMark,
    BlobGoo,
    /// Acid bitten into the surface. Permanent: no mop or cleaner lifts it.
    Etched,
}

/// Physical remains, separate from transient particles and live infestation.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
#[require(Visibility)]
pub struct FloorResidue {
    pub kind: ResidueKind,
    pub radius: f32,
    /// The wall or ceiling face it marks; `None` is the floor.
    #[serde(default)]
    pub normal: Option<Vec3>,
}

impl FloorResidue {
    /// Whether a mop or a cleaner lifts it.
    pub fn washable(&self) -> bool {
        self.kind != ResidueKind::Etched
    }
}

#[derive(Resource, Default)]
struct ResidueHistory {
    burns: HashMap<Entity, (Vec3, f32, Option<Vec3>)>,
    blob: HashMap<Entity, (Vec3, bool)>,
}

fn reset_residue_history(mut history: ResMut<ResidueHistory>) {
    *history = ResidueHistory::default();
}

#[derive(Component)]
struct ResidueDressed;

#[derive(Component, Default)]
struct SanitationRound {
    cursor: usize,
    offered_key: u64,
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<ResidueHistory>()
        .replicate::<FloorResidue>()
        .add_systems(OnExit(crate::AppState::Playing), reset_residue_history)
        .add_message::<crate::stagecraft::BlastCue>()
        .add_systems(
            Update,
            (record_burns, record_blob_remains)
                .chain()
                .in_set(UtilityAiSet::Observe)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        )
        .add_systems(
            Update,
            (equip_janitor, revoke_resolved_sabotage, advance_rounds)
                .chain()
                .in_set(UtilityAiSet::Observe)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (offer_cleanup, offer_rounds)
                .in_set(super::OpportunityProviders)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            apply_cleanup
                .in_set(UtilityAiSet::Resolve)
                .after(super::resolve_reference_actions)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(Update, dress_residue.in_set(UtilityAiSet::Publish));
}

/// A mark on the surface at `at`: the floor, or the wall or ceiling face
/// whose outward `normal` is given.
pub fn spawn_residue(
    commands: &mut Commands,
    kind: ResidueKind,
    at: Vec3,
    radius: f32,
    normal: Option<Vec3>,
) -> Entity {
    let rotation = normal.map_or(Quat::IDENTITY, |normal| {
        Quat::from_rotation_arc(Vec3::Y, normal)
    });
    commands
        .spawn((
            FloorResidue {
                kind,
                radius: radius.clamp(0.2, 3.0),
                normal,
            },
            Transform::from_translation(at).with_rotation(rotation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

fn floor_point(areas: Option<&WalkableAreas>, at: Vec3) -> Vec3 {
    Vec3::new(
        at.x,
        areas
            .and_then(|areas| {
                areas
                    .regions()
                    .iter()
                    .filter(|region| {
                        at.x >= region.bounds.min_x
                            && at.x <= region.bounds.max_x
                            && at.z >= region.bounds.min_z
                            && at.z <= region.bounds.max_z
                    })
                    .map(|region| region.floor_at(at))
                    .filter(|y| *y <= at.y + 0.05)
                    .max_by(f32::total_cmp)
            })
            .unwrap_or(0.0)
            + 0.018,
        at.z,
    )
}

/// Remember fires until their physical spill disappears, including fires
/// extinguished before evaporation. This map is bounded by live puddles.
fn record_burns(
    mut commands: Commands,
    areas: Option<Res<WalkableAreas>>,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    mut history: ResMut<ResidueHistory>,
    mut blasts: MessageReader<crate::stagecraft::BlastCue>,
) {
    let burns = &mut history.burns;
    for (entity, at, puddle) in &puddles {
        if puddle.ignited {
            burns.insert(entity, (at.translation, puddle.radius, puddle.normal));
        }
    }
    burns.retain(|entity, (at, radius, normal)| {
        if puddles.contains(*entity) {
            return true;
        }
        // A film scorches the face it burned on, not the floor beneath it.
        let surface = normal.map_or_else(
            || floor_point(areas.as_deref(), *at),
            |normal| *at - normal * crate::chem_world::FILM_LIFT,
        );
        spawn_residue(
            &mut commands,
            ResidueKind::BurnMark,
            surface,
            *radius,
            *normal,
        );
        false
    });
    for blast in blasts.read() {
        let floor = floor_point(areas.as_deref(), blast.position);
        if blast.position.y - floor.y < 1.8 {
            spawn_residue(
                &mut commands,
                ResidueKind::BurnMark,
                floor,
                (blast.power.max(0.0).sqrt() * 0.45).max(0.3),
                None,
            );
        }
    }
}

fn record_blob_remains(
    mut commands: Commands,
    areas: Option<Res<WalkableAreas>>,
    sites: Query<(Entity, &Transform, &crate::blob::BlobSite)>,
    mut history: ResMut<ResidueHistory>,
) {
    let previous = &mut history.blob;
    use crate::blob::BlobVisualStage;
    for (entity, at, site) in &sites {
        if !matches!(
            site.stage,
            BlobVisualStage::Dormant | BlobVisualStage::Spent
        ) {
            previous.insert(entity, (at.translation, false));
        }
        if site.stage == BlobVisualStage::Spent {
            if let Some((point, emitted)) = previous.get_mut(&entity) {
                if !*emitted {
                    spawn_residue(
                        &mut commands,
                        ResidueKind::BlobGoo,
                        floor_point(areas.as_deref(), *point),
                        0.8,
                        None,
                    );
                    *emitted = true;
                }
            }
        }
    }
    previous.retain(|entity, (point, emitted)| {
        if sites.contains(*entity) {
            return true;
        }
        if !*emitted {
            spawn_residue(
                &mut commands,
                ResidueKind::BlobGoo,
                floor_point(areas.as_deref(), *point),
                0.8,
                None,
            );
        }
        false
    });
}

fn equip_janitor(
    mut commands: Commands,
    crew: Query<(Entity, &CrewMember, Has<SanitationRound>), With<UtilityAgent>>,
    mops: Query<(&Container, &HeldBy)>,
) {
    for (entity, member, has_round) in &crew {
        if member.name != crate::social::JANITOR {
            continue;
        }
        if !has_round {
            commands.entity(entity).insert(SanitationRound::default());
        }
        if mops
            .iter()
            .any(|(item, holder)| holder.0 == entity && item.kind == ContainerKind::Mop)
        {
            continue;
        }
        let mop = crate::containers::spawn_container(&mut commands, ContainerKind::Mop, Vec3::ZERO);
        commands.entity(mop).insert((
            HeldBy(entity),
            ChildOf(entity),
            Transform::from_xyz(0.28, -0.28, -0.26),
        ));
    }
}

fn advance_rounds(
    mut results: MessageReader<UtilityActionResolved>,
    mut workers: Query<&mut SanitationRound>,
) {
    for result in results.read() {
        if result.key.action != UtilityActionId::MaintainPost
            || !matches!(
                result.result,
                ActionResult::Completed | ActionResult::Unreachable | ActionResult::TimedOut
            )
        {
            continue;
        }
        if let Ok(mut round) = workers.get_mut(result.agent) {
            if round.offered_key == result.key.target_key {
                round.cursor = round.cursor.wrapping_add(1);
                round.offered_key = 0;
            }
        }
    }
}

/// Patrol known public landmarks to discover dirt beyond the home department.
/// Movement, interruptions and reservations still belong to the shared kernel.
fn offer_rounds(
    posts: Res<crate::crew::CrewPosts>,
    spots: Res<super::jobs::UtilitySpots>,
    nav: Res<crate::nav::NavGraph>,
    mut workers: Query<(Entity, &Transform, &mut SanitationRound)>,
    mut offers: ResMut<super::UtilityOpportunityBuffer>,
) {
    let mut points: Vec<_> = posts.visit_points().collect();
    if points.is_empty() {
        points.extend(spots.iter().map(|(_, spot)| spot.at));
    }
    points.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then(a.z.total_cmp(&b.z))
            .then(a.y.total_cmp(&b.y))
    });
    points.dedup();
    for (entity, at, mut round) in &mut workers {
        let reachable: Vec<_> = points
            .iter()
            .copied()
            .filter(|point| nav.path(at.translation, *point).is_some())
            .collect();
        if reachable.is_empty() {
            continue;
        }
        let point = reachable[round.cursor % reachable.len()];
        let key = stable_text_key(&format!(
            "service.round.{}:{}:{}",
            point.x.to_bits(),
            point.y.to_bits(),
            point.z.to_bits()
        ));
        round.offered_key = key;
        let offer = super::UtilityOpportunity::new(
            entity,
            UtilityActionId::MaintainPost,
            UtilityBucket::Routine,
            key,
            Normalized::new(0.3).unwrap(),
        )
        .with_target(ActionTarget::Point(point))
        .with_reservation(ReservationKey(format!("service.round.{key:016x}")), 1)
        .with_timing(2.0, 90.0);
        offers.offer(offer);
    }
}

fn revoke_resolved_sabotage(
    mut commands: Commands,
    social: Option<Res<crate::social::SocialState>>,
    crew: Query<(Entity, &CrewMember), With<super::TamperAuthorization>>,
) {
    use crate::social::ResidentAntagonist;
    if !social.as_deref().is_some_and(|social| {
        social.selected(ResidentAntagonist::MalikSaboteur)
            && !social.threat_runs(ResidentAntagonist::MalikSaboteur)
    }) {
        return;
    }
    for (entity, member) in &crew {
        if member.name == crate::social::JANITOR {
            commands
                .entity(entity)
                .remove::<super::TamperAuthorization>();
        }
    }
}

fn cleanup_id(entity: Entity) -> JobTicketId {
    JobTicketId(stable_text_key(&format!(
        "service.floor.{:016x}",
        entity.to_bits()
    )))
}

fn dirt_is_safe(puddle: Option<&ChemicalPuddle>, residue: Option<&FloorResidue>) -> bool {
    // A film or mark on a wall or ceiling is out of a mop's reach; offering
    // it would strand the janitor under it.
    puddle.is_none_or(|puddle| {
        puddle.on_floor()
            && !puddle.ignited
            && puddle.solution.temperature.0 < 350.0
            && !puddle.cleaner
    }) && residue.is_none_or(|residue| residue.normal.is_none() && residue.washable())
}

#[allow(clippy::type_complexity)]
fn offer_cleanup(
    mut board: ResMut<JobBoard>,
    areas: Option<Res<WalkableAreas>>,
    nav: Res<crate::nav::NavGraph>,
    dirt: Query<
        (
            Entity,
            &Transform,
            Option<&ChemicalPuddle>,
            Option<&FloorResidue>,
        ),
        Or<(With<ChemicalPuddle>, With<FloorResidue>)>,
    >,
    janitors: Query<(&Transform, &NpcJobProfile), With<UtilityAgent>>,
    solids: Query<(&Transform, &Solid)>,
) {
    let boxes: Vec<_> = solids
        .iter()
        .map(|(at, solid)| (at.translation, solid.half_extents))
        .collect();
    let workers: Vec<_> = janitors
        .iter()
        .filter(|(_, profile)| profile.can_do(&JobCapability::new(CLEAN_FLOOR_CAPABILITY)))
        .map(|(at, _)| at.translation)
        .collect();
    // A target removed, ignited or cleaned by the player invalidates its job.
    let stale: Vec<_> = board
        .iter()
        .filter(|job| job.kind == CLEAN_FLOOR_KIND && job.state == JobTicketState::Available)
        .filter_map(|job| {
            let valid = match job.target {
                ActionTarget::Entity(entity) => {
                    dirt.get(entity).is_ok_and(|(_, _, puddle, residue)| {
                        (puddle.is_some() || residue.is_some()) && dirt_is_safe(puddle, residue)
                    })
                }
                _ => false,
            };
            (!valid).then_some(job.id)
        })
        .collect();
    for id in stale {
        board.cancel(id);
    }
    if workers.is_empty() {
        return;
    }
    let mut targets: Vec<_> = dirt
        .iter()
        .filter(|(_, _, puddle, residue)| {
            (puddle.is_some() || residue.is_some()) && dirt_is_safe(*puddle, *residue)
        })
        .filter(|(_, at, _, _)| {
            workers.iter().any(|worker| {
                areas.as_deref().is_some_and(|areas| {
                    super::can_see(*worker, at.translation, areas, &boxes, super::SIGHT_RANGE)
                }) && nav.path(*worker, at.translation).is_some()
            })
        })
        .map(|(entity, at, puddle, _)| (entity, at.translation, puddle.is_some()))
        .collect();
    targets.sort_by_key(|(entity, _, spill)| (!*spill, entity.to_bits()));
    for (entity, _, spill) in targets {
        if board
            .iter()
            .filter(|job| job.kind == CLEAN_FLOOR_KIND)
            .count()
            >= MAX_CLEANUP_JOBS
        {
            break;
        }
        let id = cleanup_id(entity);
        if board.ticket(id).is_some() {
            continue;
        }
        let _ = board.publish(JobTicket {
            id,
            domain: JobDomain::Service,
            kind: CLEAN_FLOOR_KIND.into(),
            target: ActionTarget::Entity(entity),
            reservation: ReservationKey(format!("sanitation.{:016x}", entity.to_bits())),
            reservation_capacity: 1,
            required_capability: JobCapability::new(CLEAN_FLOOR_CAPABILITY),
            bucket: UtilityBucket::Routine,
            urgency: Normalized::new(if spill { 0.8 } else { 0.65 }).unwrap(),
            perform_seconds: 4.0,
            subject: None,
            created_at: 0.0,
            deadline: None,
            risk: Normalized::ZERO,
            state: JobTicketState::Available,
        });
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn apply_cleanup(
    mut commands: Commands,
    mut results: MessageReader<UtilityActionResolved>,
    mut outcomes: MessageWriter<UtilityConsequenceResolved>,
    mut acknowledgements: ResMut<UtilityConsequenceLedger>,
    mut board: ResMut<JobBoard>,
    actors: Query<(
        &Transform,
        &NpcJobProfile,
        Option<&crate::body::Body>,
        Option<&crate::body::Bloodstream>,
    )>,
    mops: Query<(&Container, &HeldBy)>,
    dirt: Query<(&Transform, Option<&ChemicalPuddle>, Option<&FloorResidue>)>,
    areas: Option<Res<WalkableAreas>>,
    solids: Query<(&Transform, &Solid)>,
) {
    for result in results
        .read()
        .filter(|result| result.key.action == UtilityActionId::PerformJob)
    {
        let id = JobTicketId(result.key.target_key);
        let Some(ticket) = board
            .ticket(id)
            .filter(|ticket| ticket.kind == CLEAN_FLOOR_KIND)
            .cloned()
        else {
            continue;
        };
        if acknowledgements.contains(result.claim) {
            continue;
        }
        let outcome = (|| {
            if result.result != ActionResult::Completed {
                // The shared executor can now stop displaced work before its
                // timer finishes. Retain the physical reason in the outcome.
                if result.result == ActionResult::Unreachable {
                    if let ActionTarget::Entity(target) = ticket.target {
                        if let (Ok((at, ..)), Ok((target_at, ..))) =
                            (actors.get(result.agent), dirt.get(target))
                        {
                            if !super::in_handling_reach(at.translation, target_at.translation) {
                                return ConsequenceResult::Prevented(
                                    ConsequenceFailure::OutOfReach,
                                );
                            }
                        }
                    }
                }
                return ConsequenceResult::Prevented(ConsequenceFailure::Execution(result.result));
            }
            if ticket.state != JobTicketState::Completed(result.claim) {
                return ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized);
            }
            let ActionTarget::Entity(target) = ticket.target else {
                return ConsequenceResult::Prevented(ConsequenceFailure::InvalidTarget);
            };
            let Ok((at, profile, body, blood)) = actors.get(result.agent) else {
                return ConsequenceResult::Prevented(ConsequenceFailure::InvalidTarget);
            };
            if body.is_some_and(|body| body.0.collapsed)
                || blood.is_some_and(|blood| blood.0.incapacitated())
            {
                return ConsequenceResult::Prevented(ConsequenceFailure::Incapacitated);
            }
            if !profile.can_do(&JobCapability::new(CLEAN_FLOOR_CAPABILITY))
                || !mops.iter().any(|(item, holder)| {
                    holder.0 == result.agent && item.kind == ContainerKind::Mop
                })
            {
                return ConsequenceResult::Prevented(ConsequenceFailure::SupplyUnavailable);
            }
            let Ok((target_at, puddle, residue)) = dirt.get(target) else {
                return ConsequenceResult::Prevented(ConsequenceFailure::InvalidTarget);
            };
            if (puddle.is_none() && residue.is_none()) || !dirt_is_safe(puddle, residue) {
                return ConsequenceResult::Prevented(ConsequenceFailure::InvalidTarget);
            }
            if !super::in_handling_reach(at.translation, target_at.translation) {
                return ConsequenceResult::Prevented(ConsequenceFailure::OutOfReach);
            }
            let boxes: Vec<_> = solids
                .iter()
                .map(|(at, solid)| (at.translation, solid.half_extents))
                .collect();
            if !areas.as_deref().is_some_and(|areas| {
                super::can_see(
                    at.translation,
                    target_at.translation,
                    areas,
                    &boxes,
                    super::SIGHT_RANGE,
                )
            }) {
                return ConsequenceResult::Prevented(ConsequenceFailure::OutOfSight);
            }
            commands.entity(target).despawn();
            ConsequenceResult::Applied
        })();
        if acknowledgements.record(result.consequence(outcome)) {
            outcomes.write(result.consequence(outcome));
        }
        board.cancel(id);
    }
}

fn dress_residue(
    mut commands: Commands,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    assets: Option<Res<AssetServer>>,
    residues: Query<(Entity, &FloorResidue), Without<ResidueDressed>>,
) {
    let (Some(mut meshes), Some(mut materials)) = (meshes, materials) else {
        return;
    };
    for (entity, residue) in &residues {
        let material = materials.add(StandardMaterial {
            base_color: match residue.kind {
                ResidueKind::BurnMark => Color::srgba(0.05, 0.04, 0.03, 0.7),
                ResidueKind::BlobGoo => Color::srgba(0.48, 0.62, 0.22, 0.8),
                ResidueKind::Etched => Color::srgba(0.78, 0.76, 0.66, 0.55),
            },
            base_color_texture: if residue.kind == ResidueKind::BlobGoo {
                assets
                    .as_deref()
                    .map(|assets| assets.load("textures/blob_goo_pool.png"))
            } else {
                None
            },
            alpha_mode: AlphaMode::Blend,
            double_sided: true,
            perceptual_roughness: 1.0,
            ..default()
        });
        commands
            .entity(entity)
            .insert(ResidueDressed)
            .with_children(|parent| {
                parent.spawn((
                    Mesh3d(meshes.add(Circle::new(residue.radius))),
                    MeshMaterial3d(material),
                    Transform::from_xyz(0.0, 0.006, 0.0)
                        .with_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)),
                    Visibility::default(),
                    crate::fx::FxOnly,
                ));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources() -> App {
        let mut app = App::new();
        app.init_resource::<ResidueHistory>()
            .add_message::<crate::stagecraft::BlastCue>()
            .add_systems(Update, (record_burns, record_blob_remains).chain());
        app
    }

    fn count(app: &mut App, kind: ResidueKind) -> usize {
        let world = app.world_mut();
        world
            .query::<&FloorResidue>()
            .iter(world)
            .filter(|residue| residue.kind == kind)
            .count()
    }

    #[test]
    fn a_removed_fire_leaves_one_persistent_cleanable_burn_mark() {
        let mut app = sources();
        let mut puddle = ChemicalPuddle::from_solution(chem_sim::Solution::unbounded(), None);
        puddle.ignited = true;
        let fire = app
            .world_mut()
            .spawn((puddle, Transform::from_xyz(1.0, 0.02, 1.0)))
            .id();
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BurnMark), 0);
        app.world_mut().despawn(fire);
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BurnMark), 1);
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BurnMark), 1);
    }

    #[test]
    fn a_burnt_out_wall_film_scorches_its_own_face_out_of_the_janitor_s_reach() {
        let mut app = sources();
        let mut film = ChemicalPuddle::from_solution(chem_sim::Solution::unbounded(), None);
        film.normal = Some(Vec3::X);
        film.ignited = true;
        let fire = app
            .world_mut()
            .spawn((film, Transform::from_xyz(1.0, 1.5, 1.0)))
            .id();
        app.update();
        app.world_mut().despawn(fire);
        app.update();
        let world = app.world_mut();
        let marks: Vec<_> = world
            .query::<(&Transform, &FloorResidue)>()
            .iter(world)
            .map(|(at, mark)| (at.translation, *mark))
            .collect();
        assert_eq!(marks.len(), 1);
        let (at, mark) = marks[0];
        assert_eq!(mark.kind, ResidueKind::BurnMark);
        assert_eq!(mark.normal, Some(Vec3::X));
        assert!(
            (at.y - 1.5).abs() < 1e-4,
            "on the wall, not the floor: {at}"
        );
        assert!(!dirt_is_safe(None, Some(&mark)));
        let etch = FloorResidue {
            kind: ResidueKind::Etched,
            radius: 0.5,
            normal: None,
        };
        assert!(!dirt_is_safe(None, Some(&etch)), "an etch is no mop's job");
    }

    #[test]
    fn only_near_floor_blasts_leave_burn_marks() {
        let mut app = sources();
        for height in [0.5, 5.0] {
            app.world_mut().write_message(crate::stagecraft::BlastCue {
                position: Vec3::new(0.0, height, 0.0),
                power: 3.0,
            });
        }
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BurnMark), 1);
    }

    #[test]
    fn dead_blob_tissue_leaves_goo_once_and_live_tissue_is_untouched() {
        use crate::blob::{BlobSite, BlobVisualStage, SiteMount, SiteRole};
        let mut app = sources();
        let live = app
            .world_mut()
            .spawn((
                BlobSite {
                    campaign: 1,
                    index: 0,
                    parent: None,
                    role: SiteRole::Surface,
                    mount: SiteMount::Floor,
                    stage: BlobVisualStage::Active,
                    rupture: 0,
                    warning: false,
                    spread: 1,
                    grown: 20,
                    burn: 0,
                    phase: 0,
                    seared: 0,
                },
                Transform::default(),
                Visibility::Inherited,
            ))
            .id();
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BlobGoo), 0);
        assert_eq!(
            *app.world().get::<Visibility>(live).unwrap(),
            Visibility::Inherited
        );
        app.world_mut().get_mut::<BlobSite>(live).unwrap().stage = BlobVisualStage::Spent;
        app.update();
        assert_eq!(count(&mut app, ResidueKind::BlobGoo), 1);
        assert_eq!(
            *app.world().get::<Visibility>(live).unwrap(),
            Visibility::Inherited,
            "the Blob's own collapse decides when dead tissue disappears"
        );
        app.world_mut().despawn(live);
        app.update();
        assert_eq!(
            count(&mut app, ResidueKind::BlobGoo),
            1,
            "removing the spent root must not duplicate its residue"
        );
    }
}
