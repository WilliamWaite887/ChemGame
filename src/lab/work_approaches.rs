// Equipment approaches are a content contract, not just arbitrary reachable points.
#[cfg(feature = "trenchbroom")]
#[test]
fn all_department_work_approaches_face_the_matching_fixture() {
    let map = parse();
    let areas = authored_walkable_areas();
    let nav = NavGraph::build(&areas, NAV_RADIUS);
    let pos = |e: &Entity| {
        let (x, z) = origin_xz(e).unwrap();
        Vec3::new(x, 0.0, z)
    };
    let bindings = [
        (
            "engineering.generator.inspect",
            "eng.generator_turbine",
            Vec3::new(-107.3, 0.0, 27.4),
        ),
        (
            "engineering.breaker.maintenance",
            "eng.breaker_panel",
            Vec3::new(-109.375, 0.0, 22.6),
        ),
        (
            "engineering.coolant.manifold",
            "eng.pipe_manifold",
            Vec3::new(-62.5, 0.0, 28.475),
        ),
        (
            "engineering.power.monitor",
            "eng.power_monitor_console",
            Vec3::new(-75.0, 0.0, 15.125),
        ),
        (
            "engineering.atmos.air_handler",
            "ai.hub.air",
            Vec3::new(-60.25, 0.0, 15.125),
        ),
        (
            "security.kit_check",
            "sec.equipment_locker_bank",
            Vec3::new(-108.875, 0.0, 8.0),
        ),
        (
            "medical.aid_intake",
            "medical.supply_intake",
            Vec3::new(-11.75, 0.0, -1.15),
        ),
        (
            "security.aid_intake",
            "security.supply_intake",
            Vec3::new(-15.25, 0.0, 4.65),
        ),
        (
            "cargo.aid_intake",
            "cargo.supply_intake",
            Vec3::new(-13.9, 0.0, 4.65),
        ),
        (
            "engineering.aid_intake",
            "engineering.supply_intake",
            Vec3::new(-12.55, 0.0, 4.65),
        ),
        (
            "botany.aid_intake",
            "botany.supply_intake",
            Vec3::new(-11.2, 0.0, 4.65),
        ),
        (
            "service.aid_intake",
            "service.supply_intake",
            Vec3::new(-9.85, 0.0, 4.65),
        ),
        (
            "bridge.aid_intake",
            "bridge.supply_intake",
            Vec3::new(-8.5, 0.0, 4.65),
        ),
        (
            "cargo.manifest",
            "cargo.manifest_board",
            Vec3::new(-52.62500, 0.0, 38.00000),
        ),
        (
            "cargo.weigh",
            "cargo.weigh_station",
            Vec3::new(-52.62500, 0.0, 46.00000),
        ),
        (
            "cargo.sort",
            "cargo.parcel_shelf",
            Vec3::new(-52.62500, 0.0, 44.00000),
        ),
        (
            "cargo.dispatch",
            "cargo.dispatch_panel",
            Vec3::new(-66.00000, 0.0, 31.52500),
        ),
        (
            "cargo.requisition",
            "cargo.requisitions_desk",
            Vec3::new(-55.50000, 0.0, 48.40000),
        ),
        (
            "medical.bed.1",
            "med.patient_bay",
            Vec3::new(-36.20000, 0.0, 7.20000),
        ),
        (
            "medical.bed.2",
            "med.patient_bay",
            Vec3::new(-36.20000, 0.0, 0.20000),
        ),
        (
            "service.kitchen.prep",
            "svc.bar_counter",
            Vec3::new(-35.00000, 0.0, 28.90000),
        ),
        (
            "service.meal.pass",
            "svc.pass_hatch",
            Vec3::new(-28.00000, 0.0, 15.12500),
        ),
        (
            "service.cleanup",
            "svc.crockery_shelf",
            Vec3::new(-26.50000, 0.0, 28.47500),
        ),
        (
            "service.table.host",
            "svc.dining_table",
            Vec3::new(-41.50000, 0.0, 19.00000),
        ),
        (
            "bridge.helm",
            "bridge.nav_desk",
            Vec3::new(-80.00000, 0.0, 10.00000),
        ),
        (
            "bridge.comms",
            "bridge.comms_console",
            Vec3::new(-76.00000, 0.0, 10.00000),
        ),
        (
            "bridge.station.monitor",
            "bridge.console_arc",
            Vec3::new(-54.25000, 0.0, 2.35000),
        ),
        (
            "bridge.briefing",
            "bridge.briefing_table",
            Vec3::new(-50.15000, 0.0, 2.35000),
        ),
        (
            "security.dispatch",
            "sec.dispatch_console",
            Vec3::new(-85.00000, 0.0, -0.00000),
        ),
        (
            "security.desk",
            "sec.officer_desk_bank",
            Vec3::new(-104.25000, 0.0, 5.25000),
        ),
        (
            "security.evidence",
            "sec.evidence_locker_bank",
            Vec3::new(-84.62500, 0.0, -6.25000),
        ),
        (
            "security.interview.room",
            "sec.interrogation_table",
            Vec3::new(-89.50000, 0.0, -6.00000),
        ),
        (
            "botany.output.shelf",
            "bot.research_desk",
            Vec3::new(-12.80000, 0.0, 39.00000),
        ),
        (
            "botany.bed.1",
            "bot.grow_plot",
            Vec3::new(-8.00000, 0.0, 19.00000),
        ),
        (
            "botany.bed.2",
            "bot.grow_plot",
            Vec3::new(-8.00000, 0.0, 23.00000),
        ),
        (
            "botany.bed.3",
            "bot.grow_plot",
            Vec3::new(8.00000, 0.0, 19.00000),
        ),
        (
            "botany.bed.4",
            "bot.grow_plot",
            Vec3::new(8.00000, 0.0, 23.00000),
        ),
        (
            "botany.bed.5",
            "bot.grow_plot",
            Vec3::new(-12.00000, 0.0, 34.50000),
        ),
        (
            "botany.bed.6",
            "bot.grow_plot",
            Vec3::new(-8.00000, 0.0, 34.50000),
        ),
        (
            "botany.nursery.1",
            "bot.hydro_rack",
            Vec3::new(-8.00000, 0.0, 45.00000),
        ),
        (
            "botany.nursery.2",
            "bot.hydro_rack",
            Vec3::new(-8.00000, 0.0, 48.00000),
        ),
        (
            "botany.nursery.3",
            "bot.hydro_rack",
            Vec3::new(8.00000, 0.0, 45.00000),
        ),
        (
            "botany.nursery.4",
            "bot.hydro_rack",
            Vec3::new(8.00000, 0.0, 48.00000),
        ),
    ];
    for (id, kind, reference) in bindings {
        let spot = map
            .iter()
            .find(|e| property(e, "id").as_deref() == Some(id))
            .unwrap();
        let fixture = map
            .iter()
            .find(|e| {
                (property(e, "kind").as_deref() == Some(kind)
                    || property(e, "id").as_deref() == Some(kind))
                    && pos(e).distance(reference) < 0.01
            })
            .unwrap();
        let at = pos(spot);
        let delta = pos(fixture) - at;
        assert!(
            (0.5..=3.0).contains(&delta.length()),
            "{id} is not beside its equipment: {delta:?}"
        );
        let angles = property(spot, "angles").expect("work heading");
        let yaw: f32 = angles.split_whitespace().nth(1).unwrap().parse().unwrap();
        let facing = Vec3::new(yaw.to_radians().sin(), 0.0, yaw.to_radians().cos());
        assert!(
            facing.dot(delta.normalize()) > 0.99,
            "{id} faces away from its equipment"
        );
        assert_eq!(property(spot, "face_work").as_deref(), Some("true"));
        assert!(
            areas
                .regions()
                .iter()
                .any(|r| r.bounds.inset(NAV_RADIUS).holds(at)),
            "{id} is not walkable: {at:?}"
        );
        let role = id.split('.').next().unwrap();
        let role = format!("{}{}", role[..1].to_uppercase(), &role[1..]);
        assert!(
            nav.path(authored_department_home(&role), at).is_some(),
            "{id} cannot be reached"
        );
        if let Some(local) = super::tb::floor_collider_envelope(kind) {
            let angles = property(fixture, "angles").unwrap_or("0 0 0".into());
            let yaw: f32 = angles.split_whitespace().nth(1).unwrap().parse().unwrap();
            let (sin, cos) = yaw.to_radians().sin_cos();
            let hx = local.x * cos.abs() + local.z * sin.abs();
            let hz = local.x * sin.abs() + local.z * cos.abs();
            assert!(
                delta.x.abs() >= hx + 0.3 || delta.z.abs() >= hz + 0.3,
                "{id} stands inside {kind}"
            );
        }
    }
}

#[test]
fn every_rostered_worker_has_a_clear_distinct_standby_post() {
    let map = parse();
    let areas = authored_walkable_areas();
    let nav = NavGraph::build(&areas, NAV_RADIUS);
    let crew: Vec<crate::crew::CrewDef> =
        ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
    let names: Vec<_> = crew
        .iter()
        .map(|c| (c.name.as_str(), c.role.as_str()))
        .chain(crate::crew::fluff::support_crew().iter().copied())
        .collect();
    let mut used = Vec::<Vec3>::new();
    let targets: Vec<_> = map
        .iter()
        .filter(|e| classname(e).as_deref() == Some("utility_spot"))
        .filter_map(origin_xz)
        .map(|(x, z)| Vec3::new(x, 0.0, z))
        .collect();
    for (name, role) in &names {
        let post = map
            .iter()
            .find(|e| {
                classname(e).as_deref() == Some("crew_post")
                    && property(e, "kind").as_deref() == Some("work")
                    && property(e, "occupant").as_deref() == Some(*name)
            })
            .unwrap_or_else(|| panic!("{name} needs a standby post"));
        let (x, z) = origin_xz(post).unwrap();
        let at = Vec3::new(x, 0.0, z);
        assert!(
            used.iter().all(|p| p.distance(at) >= 1.4),
            "{name} overlaps another standby post"
        );
        assert!(
            targets.iter().all(|p| p.distance(at) >= 1.6),
            "{name} blocks an active work slot"
        );
        assert!(
            areas
                .regions()
                .iter()
                .any(|r| r.bounds.inset(NAV_RADIUS).holds(at)),
            "{name}'s post is not walkable"
        );
        assert!(
            nav.path(authored_department_home(role), at).is_some(),
            "{name}'s post is not reachable"
        );
        used.push(at);
    }
    assert_eq!(used.len(), 31);
}

#[test]
fn service_can_collect_every_botany_output_at_gameplay_frame_steps() {
    use bevy::prelude::*;
    let map = parse();
    let position = |e: &quake_map::Entity| {
        let (x, z) = origin_xz(e).unwrap();
        Vec3::new(x, crate::crew::BODY_OFFSET, z)
    };
    let shelf = position(
        map.iter()
            .find(|e| property(e, "id").as_deref() == Some("botany.output.shelf"))
            .unwrap(),
    )
    .with_y(0.0);
    let mut starts: Vec<_> = ["Cook Navarro", "Attendant Mensah"]
        .into_iter()
        .map(|name| {
            position(
                map.iter()
                    .find(|e| property(e, "occupant").as_deref() == Some(name))
                    .unwrap(),
            )
        })
        .collect();
    // The edge where the live cook stalled approaching the old north-side shelf.
    starts.push(Vec3::new(-16.25, crate::crew::BODY_OFFSET, 41.2));
    for reverse in [false, true] {
        let source = authored_walkable_areas();
        let mut regions: Vec<_> = source.regions().iter().collect();
        if reverse {
            regions.reverse();
        }
        let mut areas = WalkableAreas::default();
        for region in regions {
            areas.push_surface(
                region.open_bounds,
                region.room.clone(),
                region.bridge_id.clone(),
                region.floor,
            );
        }
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::npc_motion::NpcMotion>()
            .insert_resource(NavGraph::build(&areas, NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<crate::crew::ErrandResolved>()
            .add_systems(
                Update,
                (crate::npc_motion::snapshot, crate::crew::run_errands).chain(),
            );
        let actor = app
            .world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: "Cook Navarro".into(),
                    role: "Service".into(),
                },
                Transform::default(),
            ))
            .id();
        let item = app.world_mut().spawn(Transform::default()).id();
        for start in &starts {
            for output in 0..4 {
                // The actual two-column placement used by Botany::output_position.
                let destination = shelf
                    + Vec3::new(
                        (output % 2) as f32 * 0.22 - 0.11,
                        0.08,
                        (output / 2) as f32 * 0.22 - 0.11,
                    );
                app.world_mut()
                    .get_mut::<Transform>(actor)
                    .unwrap()
                    .translation = *start;
                app.world_mut()
                    .get_mut::<Transform>(item)
                    .unwrap()
                    .translation = destination;
                crate::crew::send_on_errand_with_reach(
                    &mut app.world_mut().commands(),
                    actor,
                    crate::crew::ErrandGoal::Target(item),
                    0.3,
                );
                app.world_mut().flush();
                for _ in 0..10_000 {
                    app.world_mut()
                        .resource_mut::<Time>()
                        .advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                    app.update();
                    if app.world().get::<crate::crew::Errand>(actor).is_none() {
                        break;
                    }
                }
                let at = app.world().get::<Transform>(actor).unwrap().translation;
                assert!(
                    crate::nav::flat_distance(at, destination) <= 0.31,
                    "output {output} from {start:?}, reverse={reverse}, stopped at {at:?}"
                );
            }
        }
    }
}
