mod visible_work {
    use super::*;
    use crate::utility_ai::*;
    use std::collections::{HashMap, HashSet};

    fn authored_station() -> App {
        let mut app = station();
        let data = chem();
        let config: crate::produce::ProduceConfig =
            ron::from_str(include_str!("../../assets/data/station.produce.ron")).unwrap();
        app.insert_resource(crate::produce::ProduceCatalog::from_config(
            &config,
            &data.reagents,
        ));
        let areas = crate::lab::tb_map::authored_walkable_areas();
        app.insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_systems(
                Update,
                crate::crew::run_errands.in_set(UtilityAiSet::Navigate),
            );

        let source = std::fs::read("assets/maps/lab.map").unwrap();
        let map = quake_map::parse(&mut source.as_slice()).unwrap();
        for entity in map.entities {
            let prop = |key: &str| {
                entity
                    .edict
                    .iter()
                    .find(|(k, _)| k.to_string_lossy() == key)
                    .map(|(_, v)| v.to_string_lossy().to_string())
            };
            let Some(origin) = prop("origin") else {
                continue;
            };
            let xyz: Vec<f32> = origin
                .split_whitespace()
                .map(|s| s.parse().unwrap())
                .collect();
            let at = Vec3::new(
                -xyz[1] / crate::lab::TB_SCALE,
                xyz[2] / crate::lab::TB_SCALE,
                -xyz[0] / crate::lab::TB_SCALE,
            );
            match prop("classname").as_deref() {
                Some("utility_spot") => {
                    app.world_mut()
                        .resource_mut::<crate::utility_ai::UtilitySpots>()
                        .insert(
                            prop("id").unwrap(),
                            at,
                            prop("capacity").unwrap_or("1".into()).parse().unwrap(),
                        );
                    if prop("face_work").as_deref() == Some("true") {
                        let yaw: f32 = prop("angles")
                            .unwrap()
                            .split_whitespace()
                            .nth(1)
                            .unwrap()
                            .parse()
                            .unwrap();
                        app.world_mut()
                            .resource_mut::<crate::utility_ai::UtilitySpots>()
                            .set_work_facing(
                                &prop("id").unwrap(),
                                Quat::from_rotation_y(yaw.to_radians()),
                            );
                    }
                }
                Some("department_spot") => {
                    app.world_mut()
                        .resource_mut::<crate::crew::Departments>()
                        .set(prop("department").unwrap(), at);
                }
                Some("crew_post") => {
                    let mut posts = app.world_mut().resource_mut::<crate::crew::CrewPosts>();
                    match prop("kind").as_deref() {
                        Some("work") => {
                            posts.set_work(prop("occupant").unwrap(), at);
                            if prop("face_work").as_deref() == Some("true") {
                                let yaw: f32 = prop("angles")
                                    .unwrap()
                                    .split_whitespace()
                                    .nth(1)
                                    .unwrap()
                                    .parse()
                                    .unwrap();
                                posts.set_work_facing(
                                    prop("occupant").unwrap(),
                                    at,
                                    Quat::from_rotation_y(yaw.to_radians()),
                                );
                            }
                        }
                        Some("duty") => posts.add_duty(at, Quat::IDENTITY),
                        Some("relax") => posts.add_relax(at),
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        app
    }

    #[test]
    fn all_departments_execute_visible_work_on_the_authored_map_for_300_seconds() {
        let mut app = authored_station();
        let roster: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
        let names: Vec<_> = roster
            .iter()
            .map(|c| (c.name.as_str(), c.role.as_str()))
            .chain(crate::crew::fluff::support_crew().iter().copied())
            .collect();
        let mut workers = Vec::new();
        for (name, role) in names {
            let at = app
                .world()
                .resource::<crate::crew::CrewPosts>()
                .work(name)
                .unwrap()
                .with_y(crate::crew::BODY_OFFSET);
            workers.push(
                app.world_mut()
                    .spawn((
                        CrewMember {
                            name: name.into(),
                            role: role.into(),
                        },
                        Transform::from_translation(at),
                        StationResident,
                        crate::crew::Ambient::new(0.0),
                        crate::crew::CrewRoute::standing(),
                        crate::body::Body::default(),
                        crate::body::Bloodstream::default(),
                    ))
                    .id(),
            );
        }
        // A real injured body and incident, not an injected completion.
        let at = Vec3::new(-29.0, crate::crew::BODY_OFFSET, 4.0);
        let mut body = crate::body::Body::default();
        body.0.damage.burn = chem_sim::Units::whole(8);
        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Work acceptance patient".into(),
                    role: "Cargo".into(),
                },
                Transform::from_translation(at),
                body,
                crate::body::Bloodstream::default(),
                crate::crew::CrewRoute::standing(),
                StationResident,
                UtilityControlBundle::new(UtilityAgent::new(777, 0)),
            ))
            .id();
        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                at,
                Normalized::new(0.2).unwrap(),
                0.0,
            )
            .unwrap();
        let db = ChemDb(chem());
        medical_stock::seed_starter_stock(&mut app.world_mut().resource_mut::<AidIntakes>(), &db);
        let mut progress = bevy::ecs::message::MessageCursor::<work_trace::WorkProgress>::default();
        let mut effects =
            bevy::ecs::message::MessageCursor::<UtilityConsequenceResolved>::default();
        let mut kinds = HashMap::new();
        let mut applied = HashSet::new();
        let mut arrived = HashSet::new();
        let mut claims = HashSet::new();
        let mut seen_animation = HashSet::new();
        let mut last = HashMap::new();
        let mut travelled = 0.0;
        for _ in 0..3_000 {
            tick(&mut app, 0.1);
            for event in progress.read(app.world().resource::<Messages<work_trace::WorkProgress>>())
            {
                let key = (event.agent, event.instance);
                kinds.insert(key, event.kind.clone());
                if event.phase == "CLAIM" {
                    claims.insert(key);
                }
                if event.phase == "ARRIVE" {
                    arrived.insert(key);
                }
            }
            for outcome in effects.read(
                app.world()
                    .resource::<Messages<UtilityConsequenceResolved>>(),
            ) {
                if outcome.result == ConsequenceResult::Applied {
                    let key = (outcome.agent, outcome.claim.action_instance);
                    if let Some(kind) = kinds.get(&key) {
                        assert!(
                            claims.contains(&key) && arrived.contains(&key),
                            "effect without physical lifecycle: {kind}"
                        );
                        applied.insert(kind.split('.').next().unwrap().to_string());
                    }
                }
            }
            for &worker in &workers {
                let at = app.world().get::<Transform>(worker).unwrap().translation;
                if let Some(old) = last.insert(worker, at) {
                    travelled += at.distance(old);
                }
                if let Some(status) = app.world().get::<PublicCrewStatus>(worker) {
                    if let Some(animation) = status.work_animation {
                        seen_animation.insert(animation as u8);
                    }
                    if status.activity == PublicActivity::AtPost {
                        assert!(status.assignment.is_none() && status.work_animation.is_none());
                    }
                }
            }
        }
        println!("300s work scenario: effects={applied:?}, animations={seen_animation:?}, travel={travelled:.1}m");
        for domain in [
            "cargo",
            "medical",
            "engineering",
            "botany",
            "service",
            "security",
            "bridge",
        ] {
            assert!(
                applied.contains(domain),
                "{domain} never committed work: {applied:?}"
            );
        }
        assert_eq!(seen_animation.len(), 4);
        assert!(travelled > 100.0);
    }
}
