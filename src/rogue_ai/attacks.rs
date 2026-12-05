//! What seized fixtures do to chemists, and the replicated warnings for it.
//!
//! A fixture fires only at someone its network can see: a live camera with a
//! clear line to them, or the fixture's own short-range sensor. Blinding a
//! room (or cutting the camera bank) makes its hardware nearly harmless
//! unless you walk right up to it. One attack is committed at a time
//! station-wide, through the director's pressure leases.

use bevy::prelude::*;
use bevy_replicon::prelude::*;

use super::*;
use crate::body::Body;
use crate::hazards::{HazardFelt, HazardKind};
use crate::lab::Solid;
use crate::player::Chemist;

/// How far a camera can pick a chemist out.
const CAMERA_METRES: f32 = 14.0;
/// A fixture's own sensor: right beside it, seen or not.
const SENSOR_METRES: f32 = 3.0;
/// Floor discharge reach from a terminal.
const FLOOR_RANGE: f32 = 5.0;
/// The vent lane: how far out of the wall, and how wide either side.
const LANE_NEAR: f32 = 0.2;
const LANE_FAR: f32 = 3.5;
const LANE_HALF_WIDTH: f32 = 0.8;
/// Heat vented around the core while a thermal surge goes unanswered.
pub(super) const HEAT_RADIUS: f32 = 3.0;

/// The point a wall-mounted fixture acts from: just off its wall, so its own
/// mounting wall never blocks its line.
pub(super) fn emitter(at: Transform) -> Vec3 {
    at.translation + at.rotation * Vec3::Z * 0.3
}

/// The fixture's facing in the floor plane.
fn forward(at: Transform) -> Vec2 {
    let f = at.rotation * Vec3::Z;
    Vec2::new(f.x, f.z).normalize_or_zero()
}

pub(super) fn attack_hits(kind: AttackKind, emitter: Vec3, locked: Vec3, player: Vec3) -> bool {
    if (player.y - locked.y).abs() > 1.5 {
        return false;
    }
    if kind == AttackKind::Floor {
        return Vec2::new(player.x - locked.x, player.z - locked.z).length() <= 1.0;
    }
    in_lane(
        emitter,
        Vec2::new(locked.x - emitter.x, locked.z - emitter.z),
        player,
    )
}

/// Whether `player` stands in the lane running from `emitter` along `direction`.
fn in_lane(emitter: Vec3, direction: Vec2, player: Vec3) -> bool {
    let direction = direction.normalize_or_zero();
    let to_player = Vec2::new(player.x - emitter.x, player.z - emitter.z);
    let along = to_player.dot(direction);
    let sideways = to_player.perp_dot(direction).abs();
    along > LANE_NEAR && along < LANE_FAR && sideways < LANE_HALF_WIDTH
}

pub(super) fn clear_segment(
    from: Vec3,
    to: Vec3,
    blockers: impl Iterator<Item = (Vec3, Vec3)>,
) -> bool {
    !blockers
        .into_iter()
        .any(|(center, half)| crate::interaction::authority_segment_blocked(from, to, center, half))
}

pub(super) fn attack_exposes(
    kind: AttackKind,
    emitter: Vec3,
    locked: Vec3,
    player: Vec3,
    blockers: impl Iterator<Item = (Vec3, Vec3)>,
) -> bool {
    attack_hits(kind, emitter, locked, player) && clear_segment(emitter, player, blockers)
}

/// Whether any live, unsilenced camera has a clear line to `point`.
pub(super) fn watched(
    point: Vec3,
    progress: &AiProgress,
    spots: &CrisisSpots,
    blockers: &[(Vec3, Vec3)],
    smoke: &crate::air::SmokeSight,
) -> bool {
    progress
        .fixtures
        .iter()
        .filter(|fixture| fixture.live() && fixture.silenced <= 0.0)
        .filter(|fixture| DeviceRole::of_spot(&fixture.spot) == Some(DeviceRole::Camera))
        .filter_map(|fixture| spots.get(&fixture.spot).map(emitter))
        .any(|eye| {
            eye.distance(point) <= CAMERA_METRES
                && clear_segment(eye, point, blockers.iter().copied())
                // A camera is as blind in smoke as anyone.
                && !smoke.hides(point, eye)
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn attacks(
    time: Res<Time>,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    mut progress: ResMut<AiProgress>,
    mut leases: Option<ResMut<crate::arc::director::PressureLeases>>,
    mut chemists: Query<(&Transform, &mut Body, &Chemist)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    smoke: crate::air::SmokeSight,
) {
    let Some(campaign) = campaign else { return };
    let Some(id) = ai_arc(&campaign).map(|arc| arc.id) else {
        return;
    };
    if !running(&campaign, &progress)
        || !matches!(
            progress.phase,
            AiPhase::Rogue | AiPhase::Purge | AiPhase::Lockdown
        )
        || progress.isolated
    {
        if let Some(leases) = leases.as_deref_mut() {
            leases.set(id, false);
        }
        return;
    }
    let dt = time.delta_secs().clamp(0.0, 0.25);
    // A plain borrow, so fixtures and ceasefires can be read side by side.
    let progress = &mut *progress;
    let blockers: Vec<(Vec3, Vec3)> = solids
        .iter()
        .map(|(wall, solid)| (wall.translation, solid.half_extents))
        .collect();
    let headcount = chemists.iter().count();
    // Who the network can see right now. Spread leans towards them.
    let seen: Vec<Vec3> = chemists
        .iter()
        .filter(|(_, body, _)| !body.0.collapsed)
        .map(|(at, _, _)| at.translation)
        .filter(|point| watched(*point, progress, &spots, &blockers, &smoke))
        .collect();
    if let Some(point) = seen.first() {
        progress.last_seen = Some(point.to_array());
    }
    for index in 0..progress.fixtures.len() {
        let fixture = &mut progress.fixtures[index];
        fixture.silenced = (fixture.silenced - dt).max(0.0);
        if !fixture.live() {
            continue;
        }
        let Some(role) = DeviceRole::of_spot(&fixture.spot) else {
            continue;
        };
        let Some(kind) = role.attack_kind(&fixture.spot) else {
            continue;
        };
        let Some(at) = spots.get(&fixture.spot) else {
            continue;
        };
        let source = emitter(at);
        let quiet = fixture.silenced > 0.0
            || network::department_of(&fixture.spot).is_some_and(|department| {
                progress
                    .ceasefires
                    .iter()
                    .any(|ceasefire| ceasefire.department == department)
            });
        let fixture = &progress.fixtures[index];
        let next = match fixture.attack {
            AttackPhase::Cooldown { left } if left > dt => {
                AttackPhase::Cooldown { left: left - dt }
            }
            AttackPhase::Cooldown { .. } => {
                // One attack at a time, station-wide: never two committed
                // warnings a chemist cannot both escape.
                let busy = progress
                    .fixtures
                    .iter()
                    .enumerate()
                    .any(|(other, fixture)| {
                        other != index
                            && fixture.live()
                            && matches!(fixture.attack, AttackPhase::Warning { .. })
                    });
                let allowed = leases
                    .as_deref()
                    .is_none_or(|leases| leases.room_for(id, headcount.max(1)));
                if busy || quiet || !allowed {
                    AttackPhase::Cooldown { left: 0.5 }
                } else {
                    let lane = forward(at);
                    let target = chemists.iter().find_map(|(at, body, _)| {
                        let point = at.translation;
                        let sensed = point.distance(source) <= SENSOR_METRES;
                        let visible = sensed || seen.contains(&point);
                        let reachable = match kind {
                            AttackKind::Floor => point.distance(source) <= FLOOR_RANGE,
                            AttackKind::Lane => in_lane(source, lane, point),
                        };
                        (!body.0.collapsed
                            && visible
                            && reachable
                            && (point.y - source.y).abs() < 1.8
                            && clear_segment(source, point, blockers.iter().copied()))
                        .then_some(point)
                    });
                    match target {
                        Some(point) => {
                            radio.push(
                                RadioEntry::new(
                                    RadioChannel::Engineering,
                                    match kind {
                                        AttackKind::Floor => "A terminal's floor coupling fixes on a patch of floor. A capacitor begins to charge.",
                                        AttackKind::Lane => "Louvers snap open on a wall vent. Something is pressurizing behind them.",
                                    },
                                )
                                .urgent(),
                            );
                            // A lane is fixed to the wall; only a floor
                            // discharge locks onto where the chemist stood.
                            let locked = match kind {
                                AttackKind::Floor => point,
                                AttackKind::Lane => {
                                    source + Vec3::new(lane.x, 0.0, lane.y) * (LANE_FAR * 0.5)
                                        - Vec3::Y * (source.y - point.y)
                                }
                            };
                            AttackPhase::Warning {
                                left: ATTACK_WARNING,
                                target: locked.to_array(),
                            }
                        }
                        None => AttackPhase::Cooldown { left: 1.0 },
                    }
                }
            }
            AttackPhase::Warning { left, target } if left > dt => AttackPhase::Warning {
                left: left - dt,
                target,
            },
            AttackPhase::Warning { target, .. } => {
                let locked = Vec3::from_array(target);
                for (at, mut body, chemist) in &mut chemists {
                    if body.0.collapsed
                        || !attack_exposes(
                            kind,
                            source,
                            locked,
                            at.translation,
                            blockers.iter().copied(),
                        )
                    {
                        continue;
                    }
                    body.0.apply(chem_sim::Damage::of(
                        match kind {
                            AttackKind::Floor => chem_sim::DamageKind::Burn,
                            AttackKind::Lane => chem_sim::DamageKind::Toxin,
                        },
                        chem_sim::Units::whole(8),
                    ));
                    felt.write(ToClients {
                        targets: SendTargets::Single(chemist.client),
                        message: HazardFelt {
                            kind: match kind {
                                AttackKind::Floor => HazardKind::Blast,
                                AttackKind::Lane => HazardKind::Smoke,
                            },
                            strength: 0.55,
                            from: Some(source),
                        },
                    });
                }
                AttackPhase::Recovery {
                    left: ATTACK_RECOVERY,
                }
            }
            AttackPhase::Recovery { left } if left > dt => {
                AttackPhase::Recovery { left: left - dt }
            }
            AttackPhase::Recovery { .. } => AttackPhase::Cooldown { left: 5.0 },
        };
        progress.fixtures[index].attack = next;
    }
    let answering = (progress.phase == AiPhase::Purge
        || (progress.phase == AiPhase::Rogue && progress.transfer_warned))
        && leases.as_deref().is_none_or(|leases| leases.room_for(id, headcount.max(1)));
    let urgent = answering || progress
            .fixtures
            .iter()
            .any(|fixture| fixture.live() && matches!(fixture.attack, AttackPhase::Warning { .. }));
    if let Some(leases) = leases.as_deref_mut() {
        leases.set(id, urgent);
    }
}

/// Every committed warning, as (kind byte, locked point, emitter).
fn committed(progress: &AiProgress, spots: &CrisisSpots) -> Vec<(u8, [f32; 3], Vec3)> {
    let mut found: Vec<(u8, [f32; 3], Vec3)> = progress
        .fixtures
        .iter()
        .filter(|fixture| fixture.live())
        .filter_map(|fixture| {
            let AttackPhase::Warning { target, .. } = fixture.attack else {
                return None;
            };
            let kind = DeviceRole::of_spot(&fixture.spot)?.attack_kind(&fixture.spot)?;
            Some((kind.wire(), target, emitter(spots.get(&fixture.spot)?)))
        })
        .collect();
    if progress.phase == AiPhase::Purge
        && matches!(progress.purge.counter, Countermeasure::Thermal { .. })
        && progress.purge.heat_in <= ATTACK_WARNING
    {
        if let Some(core) = spots.get(CORE) {
            let ground = core.translation - Vec3::Y * 0.95;
            found.push((HEAT_WARNING, ground.to_array(), core.translation));
        }
    }
    found
}

pub(super) fn sync_warnings(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    spots: Res<CrisisSpots>,
    warnings: Query<(Entity, &AiWarning)>,
) {
    // The running AI arc's id, as its warnings carry it.
    let current = campaign
        .as_deref()
        .filter(|c| running(c, &progress))
        .and_then(ai_arc)
        .map(|arc| arc.id.0);
    let committed = if current.is_some() {
        committed(&progress, &spots)
    } else {
        Vec::new()
    };
    for (entity, warning) in &warnings {
        let keep = current.is_some_and(|id| {
            warning.campaign == id
                && committed
                    .iter()
                    .any(|(kind, target, _)| *kind == warning.kind && *target == warning.target)
        });
        if !keep {
            commands.entity(entity).despawn();
        }
    }
    let Some(campaign) = current else { return };
    for (kind, target, emitter) in committed {
        if warnings.iter().any(|(_, warning)| {
            warning.campaign == campaign && warning.kind == kind && warning.target == target
        }) {
            continue;
        }
        let locked = Vec3::from_array(target);
        let (at, rotation) = match kind {
            1 => {
                let delta =
                    Vec2::new(locked.x - emitter.x, locked.z - emitter.z).normalize_or_zero();
                let center = emitter + Vec3::new(delta.x * 1.75, 0.0, delta.y * 1.75);
                let center = Vec3::new(center.x, locked.y + 0.65, center.z);
                (center, Quat::from_rotation_y(delta.x.atan2(delta.y)))
            }
            _ => (locked + Vec3::Y * 0.04, Quat::IDENTITY),
        };
        commands.spawn((
            AiWarning {
                campaign,
                kind,
                target,
            },
            Transform::from_translation(at).with_rotation(rotation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}
