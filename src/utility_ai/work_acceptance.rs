mod visible_work {
    use super::*;
    use crate::utility_ai::*;
    use std::collections::{HashMap, HashSet};

    pub(super) fn authored_station_for_stall() -> App {
        authored_station()
    }

    pub(super) fn spawn_roster_for_stall(app: &mut App) -> Vec<Entity> {
        spawn_roster(app)
    }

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

    /// Every authored and support resident, standing at their own work post.
    fn spawn_roster(app: &mut App) -> Vec<Entity> {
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
        workers
    }

    #[test]
    fn all_departments_execute_visible_work_on_the_authored_map_for_300_seconds() {
        let mut app = authored_station();
        let workers = spawn_roster(&mut app);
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

mod engineering_stall {
    use super::*;
    use crate::utility_ai::*;
    use std::collections::HashMap;

    /// From a live run: four engineers finished their opening jobs, went to
    /// standby, and an Engineering ticket then sat `Available` for over a
    /// minute beside them. Investigated with this test: the waiting tickets
    /// needed a specialist the others are not qualified to stand in for, which
    /// is authored staffing. The kernel invariant that remains is that a
    /// *qualified* engineer on standby claims new work within a few
    /// reconsiderations.
    #[test]
    fn engineering_work_is_claimed_promptly_on_the_authored_map() {
        let mut app = visible_work::authored_station_for_stall();
        let workers = visible_work::spawn_roster_for_stall(&mut app);
        let engineers: Vec<Entity> = workers
            .iter()
            .copied()
            .filter(|worker| {
                app.world()
                    .get::<CrewMember>(*worker)
                    .is_some_and(|member| member.role == "Engineering")
            })
            .collect();
        assert!(!engineers.is_empty(), "the roster has engineers");

        let mut rejections = bevy::ecs::message::MessageCursor::<UtilitySwitchRejected>::default();
        let mut refusals: HashMap<String, usize> = HashMap::new();
        // Seconds each Engineering ticket spent `Available` while an engineer
        // qualified for it stood on standby.
        let mut idle_wait: HashMap<JobTicketId, f32> = HashMap::new();
        let mut worst = (0.0f32, String::new());
        for _ in 0..2_400 {
            tick(&mut app, 0.1);
            for rejection in
                rejections.read(app.world().resource::<Messages<UtilitySwitchRejected>>())
            {
                if engineers.contains(&rejection.agent) {
                    *refusals
                        .entry(format!("{:?}", rejection.reason))
                        .or_default() += 1;
                }
            }
            let board = app.world().resource::<JobBoard>();
            // Engineering staff are specialists (`engineering_profile`), so a
            // ticket only counts as stalled while someone *qualified* for it
            // stands idle. Waiting for the one specialist to finish other work
            // is the department's authored staffing, not a kernel stall.
            let available: Vec<(JobTicketId, String, bool)> = board
                .iter()
                .filter(|ticket| {
                    ticket.domain == JobDomain::Engineering
                        && ticket.state == JobTicketState::Available
                })
                .map(|ticket| {
                    let qualified_on_standby =
                        engineers.iter().any(|engineer| {
                            app.world()
                                .get::<NpcJobProfile>(*engineer)
                                .is_some_and(|profile| ticket.available_to(profile))
                                && app.world().get::<CurrentAction>(*engineer).is_some_and(
                                    |action| action.key.action == UtilityActionId::MaintainPost,
                                )
                        });
                    (ticket.id, ticket.kind.clone(), qualified_on_standby)
                })
                .collect();
            idle_wait.retain(|id, _| available.iter().any(|(open, _, _)| open == id));
            for (id, kind, standby) in available {
                let wait = idle_wait.entry(id).or_default();
                if standby {
                    *wait += 0.1;
                }
                if *wait > worst.0 {
                    worst = (*wait, kind);
                }
            }
        }
        println!(
            "engineering stall scenario: worst idle wait {:.1}s on {}, engineer refusals {refusals:?}",
            worst.0, worst.1
        );
        assert!(
            worst.0 < 10.0,
            "{} sat available for {:.1}s while a qualified engineer stood on standby; refusals {refusals:?}",
            worst.1,
            worst.0
        );
    }
}

mod shared_scale {
    use super::*;
    use crate::utility_ai::*;
    use std::collections::HashMap;

    /// No department is kept from its breaks by its own work: on the authored
    /// map every department chooses to eat or rest at a moderate pressure,
    /// well short of the urgent threshold.
    ///
    /// Measured as the need's value at the moment the break is *chosen*. Needs
    /// are sped up so a ten-minute shift covers several breaks; thresholds and
    /// the selector are untouched.
    ///
    /// What this does and does not show, measured when the shared urgency
    /// scale was introduced: with the old 0.92-1.0 tables restored, this map
    /// still gave 0.59-0.69 here, against 0.52-0.65 on the shared scale. Most
    /// of these departments' tickets are already claimed by a colleague, so an
    /// idle resident weighs a break against standing at a post, not against
    /// near-maximal work. This is a guard against a department being starved
    /// of breaks, not proof of the rescale, which only matters while a board
    /// has unclaimed work.
    #[test]
    fn every_department_takes_breaks_at_a_moderate_pressure_on_the_authored_map() {
        let mut app = visible_work::authored_station_for_stall();
        {
            let mut tuning = app.world_mut().resource_mut::<NeedsTuning>();
            tuning.rates.hunger_per_second *= 4.0;
            tuning.rates.fatigue_per_second *= 4.0;
        }
        let workers = visible_work::spawn_roster_for_stall(&mut app);

        // Pressure at the moment each break is chosen, per department.
        let mut pressure: HashMap<String, Vec<f32>> = HashMap::new();
        let mut breaking: HashMap<Entity, u64> = HashMap::new();
        for _ in 0..6_000 {
            tick(&mut app, 0.1);
            for worker in &workers {
                let world = app.world();
                let Some(action) = world.get::<CurrentAction>(*worker) else {
                    breaking.remove(worker);
                    continue;
                };
                let need = match action.key.action {
                    UtilityActionId::EatFood => world.get::<NpcNeeds>(*worker).map(|n| n.hunger),
                    UtilityActionId::Rest => world.get::<NpcNeeds>(*worker).map(|n| n.fatigue),
                    _ => {
                        breaking.remove(worker);
                        continue;
                    }
                };
                if breaking.insert(*worker, action.instance) == Some(action.instance) {
                    continue;
                }
                let role = world.get::<CrewMember>(*worker).unwrap().role.clone();
                pressure.entry(role).or_default().extend(need);
            }
        }
        let mean = |values: &Vec<f32>| values.iter().sum::<f32>() / values.len() as f32;
        let summary: Vec<String> = pressure
            .iter()
            .map(|(role, values)| format!("{role} {:.2} (n={})", mean(values), values.len()))
            .collect();
        println!("shared scale scenario: mean need when a break is chosen: {summary:?}");
        for role in ["Engineering", "Botany", "Cargo", "Service"] {
            let values = pressure
                .get(role)
                .unwrap_or_else(|| panic!("nobody in {role} took a break: {summary:?}"));
            assert!(
                mean(values) < 0.75,
                "{role} only breaks at {:.2} pressure: {summary:?}",
                mean(values)
            );
        }
    }
}
