//! Opt-in rendered review of real work, also usable with --host/--join.
//! Use an isolated CHEMGAME_DATA_ROOT; this never fabricates action results.
use super::*;
use bevy::render::view::screenshot::{save_to_disk, Screenshot};
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Serialize, Deserialize)]
struct Selection {
    step: usize,
    worker: String,
    animation: Option<PublicWorkAnimation>,
}

#[derive(Resource)]
struct Review {
    output: std::path::PathBuf,
    started: f64,
    selected_at: f64,
    step: usize,
    seeded: bool,
    reported_at: f64,
    captures: HashMap<(usize, usize), f64>,
}

pub(super) fn install(app: &mut App) {
    let mut args = std::env::args();
    if !args.any(|a| a == "--npc-work-playtest") {
        return;
    }
    let output = args
        .next()
        .expect("--npc-work-playtest requires an output directory")
        .into();
    app.replicate::<Selection>()
        .insert_resource(Review {
            output,
            started: 0.0,
            selected_at: 0.0,
            step: 0,
            seeded: false,
            reported_at: 0.0,
            captures: HashMap::default(),
        })
        .add_systems(
            PostUpdate,
            drive
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(resource_exists::<crate::lab::MapReady>),
        );
}

const DEPARTMENTS: [&str; 8] = [
    "Standby",
    "Medical",
    "Cargo",
    "Service",
    "Botany",
    "Engineering",
    "Security",
    "Bridge",
];

fn drive(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let mode = world
        .get_resource::<crate::net::LaunchMode>()
        .copied()
        .unwrap_or_default();
    let authority = !matches!(
        mode,
        crate::net::LaunchMode::Join(_) | crate::net::LaunchMode::JoinSteam(_)
    );
    if mode == crate::net::LaunchMode::Host
        && world.resource::<Review>().started == 0.0
        && world.query::<&crate::player::Chemist>().iter(world).count() < 2
    {
        return;
    }
    world.resource_scope(|world, mut review: Mut<Review>| {
        drive_review(world, &mut review, now, authority);
    });
}

fn drive_review(world: &mut World, review: &mut Review, now: f64, authority: bool) {
    if review.started == 0.0 {
        review.started = now;
    }
    if authority && now - review.started < 10.0 {
        return;
    }
    if now - review.started > 420.0 {
        let _ = std::fs::create_dir_all(&review.output);
        let failure = format!(
            "FAILED: timed out at department {} with {} captures",
            review.step,
            review.captures.len()
        );
        let _ = std::fs::write(review.output.join("result.txt"), failure);
        world.write_message(AppExit::error());
        return;
    }
    let selection = world
        .query::<(Entity, &Selection)>()
        .iter(world)
        .next()
        .map(|(e, s)| (e, s.clone()));
    if authority && selection.is_none() && now - review.reported_at > 10.0 {
        review.reported_at = now;
        let mut diagnostic = String::new();
        for (entity, member, action, profile, owner) in world
            .query::<(
                Entity,
                &CrewMember,
                Option<&CurrentAction>,
                Option<&NpcJobProfile>,
                Option<&ControlOwner>,
            )>()
            .iter(world)
            .filter(|(_, member, ..)| member.role == DEPARTMENTS[review.step.min(7)])
        {
            diagnostic.push_str(&format!(
                "{}: owner={owner:?} profile={profile:?} action={action:?}\n",
                member.name
            ));
            if let Some(log) = world.get_resource::<UtilityDecisionLog>() {
                for record in log.entries(entity) {
                    diagnostic.push_str(&format!("  {record:?}\n"));
                }
            }
        }
        for ticket in world.resource::<JobBoard>().iter() {
            if ticket.domain.department().label() == DEPARTMENTS[review.step.min(7)] {
                diagnostic.push_str(&format!("{ticket:?}\n"));
            }
        }
        let _ = std::fs::create_dir_all(&review.output);
        let _ = std::fs::write(review.output.join("waiting.txt"), diagnostic);
    }
    if authority {
        if selection.is_some() && now - review.selected_at > 1.5 {
            if review.captures.contains_key(&(review.step, 1)) {
                review.step += 1;
            }
            if let Some((e, _)) = selection.as_ref() {
                world.despawn(*e);
            }
        }
        if review.step == 1 && !review.seeded {
            let patient = world
                .query::<(Entity, &CrewMember, &Transform)>()
                .iter(world)
                .find(|(_, m, _)| m.name == "Orderly Imani")
                .map(|(e, _, t)| (e, t.translation));
            if let Some((patient, at)) = patient {
                world.get_mut::<Body>(patient).unwrap().0.damage.burn = chem_sim::Units::whole(8);
                let time = world.resource::<Time>().elapsed_secs();
                let _ = world.resource_mut::<IncidentLedger>().create(
                    IncidentKind::Burn,
                    JobDomain::Medical,
                    patient,
                    None,
                    at,
                    Normalized::new(0.35).unwrap(),
                    time,
                );
                review.seeded = true;
            }
        }
        if review.step < DEPARTMENTS.len()
            && (selection.is_none() || now - review.selected_at > 1.5)
        {
            let role = DEPARTMENTS[review.step];
            let ready = world
                .query::<(&CrewMember, &PublicCrewStatus, Option<&CurrentAction>)>()
                .iter(world)
                .find(|(m, s, a)| {
                    if review.step == 0 {
                        s.activity == PublicActivity::AtPost
                    } else {
                        m.role == role
                            && s.work_animation.is_some()
                            && s.assignment
                                .as_ref()
                                .is_some_and(|a| a.department.label() == role)
                            && a.is_some_and(|a| {
                                a.key.action == UtilityActionId::PerformJob
                                    && a.phase == ActionPhase::Performing
                                    && a.perform_for - a.phase_elapsed > 1.0
                            })
                    }
                })
                .map(|(m, s, _)| (m.name.clone(), s.work_animation));
            if let Some((worker, animation)) = ready {
                world.spawn((
                    Replicated,
                    Selection {
                        step: review.step,
                        worker,
                        animation,
                    },
                ));
                review.selected_at = now;
            }
        }
    }
    let selected = world.query::<&Selection>().iter(world).next().cloned();
    if let Some(selected) = selected {
        let actor = world
            .query::<(Entity, &CrewMember, &Transform, &PublicCrewStatus)>()
            .iter(world)
            .find(|(_, m, _, _)| m.name == selected.worker)
            .map(|(e, _, t, s)| (e, *t, s.clone()));
        if let Some((entity, at, status)) = actor {
            if let Some(mut capture) = world.get_resource_mut::<crate::capture::CaptureState>() {
                capture.free_camera = true;
            }
            let forward = at.rotation * Vec3::Z;
            let right = at.rotation * Vec3::X;
            let offsets = [
                -forward * 2.4 + right * 1.5,
                -forward * 2.4 - right * 1.5,
                right * 2.5 - forward * 0.5,
                -right * 2.5 - forward * 0.5,
            ];
            let offset = world
                .get_resource::<crate::lab::WalkableAreas>()
                .and_then(|areas| {
                    let room = areas.room_at(at.translation);
                    [1.0, 0.6]
                        .into_iter()
                        .flat_map(|scale| offsets.map(|offset| offset * scale))
                        .find(|offset| {
                            (0..=12).all(|i| {
                                let point = at.translation + *offset * (i as f32 / 12.0);
                                areas.room_at(point) == room
                                    && areas
                                        .regions()
                                        .iter()
                                        .any(|r| r.bounds.inset(0.15).holds(point))
                            })
                        })
                })
                .unwrap_or(offsets[0]);
            let eye = at.translation + offset + Vec3::Y * 1.1;
            let camera = Transform::from_translation(eye)
                .looking_at(at.translation + Vec3::Y * 0.3, Vec3::Y);
            for mut t in world
                .query_filtered::<&mut Transform, With<crate::player::PlayerCamera>>()
                .iter_mut(world)
            {
                *t = camera;
            }
            let rendered_clip = crate::crew::presented_animation(world, entity);
            let matches = status.work_animation == selected.animation
                && selected
                    .animation
                    .is_none_or(|a| rendered_clip == Some(a.clip().name()))
                && (selected.step != 0 || status.activity == PublicActivity::AtPost);
            let first = review.captures.get(&(selected.step, 0)).copied();
            let frame = match first {
                None => Some(0),
                Some(first)
                    if now - first > 0.25 && !review.captures.contains_key(&(selected.step, 1)) =>
                {
                    Some(1)
                }
                _ => None,
            };
            if matches {
                if let Some(frame) = frame {
                    std::fs::create_dir_all(&review.output).unwrap();
                    let stem = format!(
                        "{:02}-{}-{frame}",
                        selected.step, DEPARTMENTS[selected.step]
                    );
                    let _ = std::fs::write(
                        review.output.join(format!("{stem}.txt")),
                        format!(
                            "{}\n{status:?}\nposition={:?}\nrendered_clip={rendered_clip:?}",
                            selected.worker, at.translation
                        ),
                    );
                    world
                        .spawn(Screenshot::primary_window())
                        .observe(save_to_disk(review.output.join(format!("{stem}.png"))));
                    review.captures.insert((selected.step, frame), now);
                }
            }
        }
    }
    let complete = review.captures.len() == 16;
    let saved = complete
        && (0..8).all(|step| {
            (0..2).all(|frame| {
                review
                    .output
                    .join(format!("{step:02}-{}-{frame}.png", DEPARTMENTS[step]))
                    .exists()
            })
        });
    if saved && now - review.selected_at > 4.0 {
        std::fs::write(
            review.output.join("result.txt"),
            "PASS: standby and all seven departments captured twice from real public work state",
        )
        .unwrap();
        world.write_message(AppExit::Success);
    }
}
