//! Disposable rendering of the production apparatus and controls; no career is opened.
use super::*;
use bevy::{
    asset::RenderAssetUsages,
    camera::RenderTarget,
    render::{
        render_resource::{Extent3d, PollType, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderDevice,
        view::screenshot::{save_to_disk, Screenshot},
        RenderPlugin,
    },
    window::ExitCondition,
    winit::WinitPlugin,
};

#[test]
#[ignore = "requires a GPU; renders the real bench under target/bench-preview"]
fn render_bench_preview() {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .set(AssetPlugin {
                file_path: format!("{}/assets", env!("CARGO_MANIFEST_DIR")),
                ..default()
            })
            .disable::<WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<bevy::log::LogPlugin>(),
    )
    .init_state::<AppState>()
    .init_resource::<crate::ui::BookIconAssets>()
    .init_resource::<ui::BenchNumberDraft>()
    .init_resource::<crate::local_input::text_entry::TextEntry>()
    .insert_resource(ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    ))
    .insert_resource({
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let mut knowledge = crate::knowledge::Knowledge::new(&data);
        knowledge.unlock_all(&data);
        knowledge
    })
    .insert_resource(ClearColor(Color::srgb(0.08, 0.12, 0.14)))
    .insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.75, 0.85, 1.0),
        brightness: 180.0,
        ..default()
    })
    .add_message::<BenchCommand>()
    .add_message::<crate::interaction::LeaveMachineRequested>()
    .add_plugins((presentation::BenchPresentationPlugin, ui::BenchUiPlugin))
    .add_systems(Update, crate::ui::button_feedback.after(ui::BenchUiUpdate))
    .add_systems(
        Startup,
        (
            crate::lab::load_machine_assets,
            crate::containers::load_container_assets,
            crate::ui::spawn_order_queue,
        ),
    )
    .add_systems(
        Update,
        (
            crate::lab::dress_machines,
            crate::containers::dress_containers,
            crate::containers::update_liquid_visuals,
        )
            .chain(),
    );
    crate::ui::design_preview::resources(&mut app);
    crate::ui::design_preview::bench_beaker_previews(&mut app);
    app.world_mut()
        .resource_mut::<NextState<AppState>>()
        .set(AppState::Playing);
    app.finish();
    app.cleanup();
    let mut target = Image::new_uninit(
        Extent3d {
            width: 1366,
            height: 768,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    let image = app.world_mut().resource_mut::<Assets<Image>>().add(target);
    let bench = app
        .world_mut()
        .spawn((
            Machine::new(MachineKind::SynthesisBench),
            BenchState {
                modules: [true; 4],
                flowing: [Units::from_f64(0.2), Units::ZERO, Units::ZERO],
                flow_colors: [[0.1, 0.1, 0.1]; 3],
                powered: true,
                temperature: 330.0,
                ..default()
            },
            Transform::from_xyz(0.0, 0.475, 0.0),
        ))
        .id();
    let actor = app
        .world_mut()
        .spawn((
            crate::player::LocalPlayer,
            crate::containers::ActiveHand::default(),
            InteractionMode::UsingMachine(bench),
        ))
        .id();
    for (slot, key, amount) in [
        (
            crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
            "saline_glucose",
            10,
        ),
        (
            crate::containers::CarrySlot::Hand(crate::containers::Hand::Left),
            "water",
            0,
        ),
        (crate::containers::CarrySlot::Pack(0), "iodine", 8),
    ] {
        let mut c = Container::new(ContainerKind::LargeBeaker);
        let id = app.world().resource::<ChemDb>().reagent(key);
        let _ = c.solution.add_profiled(id, Units::whole(amount), 0.8, 7.0);
        if slot == crate::containers::CarrySlot::Pack(0) {
            let potassium = app.world().resource::<ChemDb>().reagent("potassium");
            let water = app.world().resource::<ChemDb>().reagent("water");
            let _ = c.solution.add(potassium, Units::whole(8));
            let _ = c.solution.add(water, Units::whole(2));
        }
        app.world_mut().spawn((
            c,
            InventorySlot { owner: actor, slot },
            LoadedBy(vec![actor]),
            Transform::default(),
            Visibility::Hidden,
        ));
    }
    app.world_mut().spawn((
        Camera3d::default(),
        crate::player::PlayerCamera { chemist: actor },
        IsDefaultUiCamera,
        RenderTarget::Image(image.clone().into()),
        Transform::from_xyz(0.0, 2.475, 2.3).looking_at(Vec3::new(0.0, 0.725, 0.0), Vec3::Y),
    ));
    app.world_mut().spawn((
        DirectionalLight {
            illuminance: 8000.0,
            ..default()
        },
        Transform::from_xyz(-3.0, 6.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let floor = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(7.0, 0.1, 5.0));
    let material = app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::srgb(0.14, 0.19, 0.21),
            perceptual_roughness: 0.9,
            ..default()
        });
    app.world_mut().spawn((
        Mesh3d(floor),
        MeshMaterial3d(material),
        Transform::from_xyz(0.0, -0.05, 0.0),
    ));
    let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/bench-preview");
    std::fs::create_dir_all(&output).unwrap();
    let mut failures = Vec::new();
    for (scenario, upgraded) in [("basic", false), ("selected", false), ("advanced", true)] {
        app.world_mut()
            .resource_mut::<crate::ui::BookView>()
            .held_slot = (scenario == "selected").then_some(crate::containers::CarrySlot::Pack(0));
        // A focused staged recipe on the bench's own bar, fed from Feed A.
        let focus = match scenario {
            "basic" => Some("saline_glucose"),
            "advanced" => Some("synthflesh"),
            _ => None,
        };
        let focus = focus.and_then(|key| {
            app.world()
                .resource::<ChemDb>()
                .reactions
                .find(key)
                .map(|r| r.id)
        });
        app.world_mut()
            .resource_mut::<crate::ui::BookView>()
            .recipe_focus = crate::recipe_focus::RecipeFocus {
            root: focus,
            pinned: None,
        };
        let old: Vec<_> = app
            .world_mut()
            .query_filtered::<Entity, With<InBench>>()
            .iter(app.world())
            .collect();
        for entity in old {
            app.world_mut().despawn(entity);
        }
        let mut state = BenchState {
            modules: [upgraded; 4],
            powered: upgraded,
            temperature: if upgraded { 330.0 } else { Kelvin::AMBIENT.0 },
            ..default()
        };
        if upgraded {
            state.feeds[0] = MeteredFlow {
                rate: 1.0,
                target: Some(Units::whole(10)),
                delivered: Units::whole(4),
                running: true,
            };
            state.flowing[0] = Units::from_f64(0.1);
            state.flow_colors[0] = [0.1; 3];
            state.feeds[1] = state.feeds[0].clone();
            state.flowing[1] = Units::from_f64(0.1);
            state.flow_colors[1] = [0.65, 0.7, 0.85];
        }
        app.world_mut().entity_mut(bench).insert(state);
        let vessels = if upgraded {
            vec![
                (BenchSocket::FeedA, vec![("carbon", 25)], 293.15),
                (BenchSocket::FeedB, vec![("kelotane", 30)], 293.15),
                (
                    BenchSocket::Reaction,
                    vec![
                        ("synthflesh_unfinished", 40),
                        ("saline_glucose", 5),
                        ("inaprovaline", 5),
                        ("water", 10),
                        ("saltwater", 5),
                    ],
                    330.0,
                ),
                (BenchSocket::Collection, vec![("synthflesh", 15)], 300.0),
                (BenchSocket::Catalyst, vec![("copper", 1)], 293.15),
            ]
        } else {
            vec![
                (BenchSocket::FeedA, vec![("sugar", 10)], 293.15),
                (
                    BenchSocket::Reaction,
                    vec![("saltwater", 20), ("water", 10)],
                    293.15,
                ),
                (BenchSocket::Collection, vec![], 293.15),
            ]
        };
        for (socket, parts, temp) in vessels {
            let mut c = Container::new(socket.fixed().unwrap_or(ContainerKind::LargeBeaker));
            for (key, amount) in parts {
                let id = app.world().resource::<ChemDb>().reagent(key);
                let _ = c.solution.add_profiled(id, Units::whole(amount), 0.8, 7.0);
            }
            c.solution.temperature = Kelvin(temp);
            app.world_mut().spawn((
                c,
                InBench { bench, socket },
                Transform::from_translation(Vec3::new(0.0, 0.475, 0.0) + socket.offset()),
            ));
        }
        ensure_fixed_vessels(app.world_mut());
        for _ in 0..70 {
            frame(&mut app);
        }
        for (width, height, fov, scale, label) in [
            (1366, 768, 45.0_f32, 1.0, "desktop"),
            (1280, 800, 45.0, 1.0, "deck"),
            (2560, 1440, 45.0, 1.0, "wide"),
            (1280, 800, 30.0, 0.75, "deck-narrow-small-ui"),
            (1280, 800, 90.0, 1.5, "deck-wide-large-ui"),
            (1366, 768, 30.0, 1.5, "desktop-narrow-large-ui"),
            (2560, 1440, 90.0, 0.75, "wide-wide-small-ui"),
        ] {
            app.world_mut().resource_mut::<UiScale>().0 = scale;
            let camera = app
                .world_mut()
                .query_filtered::<Entity, With<crate::player::PlayerCamera>>()
                .single(app.world())
                .unwrap();
            if let Projection::Perspective(projection) = app
                .world_mut()
                .get_mut::<Projection>(camera)
                .unwrap()
                .into_inner()
            {
                projection.fov = fov.to_radians();
            }
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .get_mut(&image)
                .unwrap()
                .resize(Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                });
            for _ in 0..20 {
                frame(&mut app);
            }
            let result = validate(app.world_mut(), width as f32, height as f32, fov, scale);
            if result.is_err() {
                let world = app.world_mut();
                let sizes: Vec<_> = world
                    .query::<(&ui::StationCard, &ComputedNode)>()
                    .iter(world)
                    .map(|(s, n)| (s.0, n.size() * n.inverse_scale_factor()))
                    .collect();
                let camera = world
                    .query_filtered::<&Transform, With<crate::player::PlayerCamera>>()
                    .single(world)
                    .unwrap();
                eprintln!("{scenario}/{label}: measured cards {sizes:?}, camera {camera:?}");
            }
            let path = output.join(format!("bench-profile-{scenario}-{label}.png"));
            app.world_mut()
                .spawn(Screenshot::image(image.clone()))
                .observe(save_to_disk(path.clone()));
            for _ in 0..8 {
                frame(&mut app);
            }
            assert!(path.exists(), "screenshot was not written");
            println!("{}", path.display());
            if let Err(error) = result {
                failures.push(format!("{scenario}/{label}: {error}"));
            }
            if scenario == "selected" && (label == "desktop" || label == "deck-wide-large-ui") {
                ui::preview_feed_pour(app.world_mut());
                for _ in 0..6 {
                    frame(&mut app);
                }
                let world = app.world_mut();
                assert!(world.query::<&Text>().iter(world).any(|text| text.0 == "Add to Feed A"));
                let path = output.join(format!("bench-pour-{label}.png"));
                app.world_mut()
                    .spawn(Screenshot::image(image.clone()))
                    .observe(save_to_disk(path.clone()));
                for _ in 0..8 {
                    frame(&mut app);
                }
                assert!(path.exists(), "feed picker screenshot was not written");
                app.world_mut().resource_mut::<ui::FeedPour>().close(InteractionMode::UsingMachine(bench));
                for _ in 0..4 {
                    frame(&mut app);
                }
            }
            if upgraded && (label == "desktop" || label == "deck-wide-large-ui") {
                let mode = InteractionMode::UsingMachine(bench);
                crate::ui::design_preview::bench_notebook_preview(app.world_mut(), mode, true);
                for _ in 0..12 {
                    frame(&mut app);
                }
                crate::ui::design_preview::assert_visible_notebook_action(app.world_mut());
                let path = output.join(format!("bench-notebook-{label}.png"));
                app.world_mut().spawn(Screenshot::image(image.clone()))
                    .observe(save_to_disk(path.clone()));
                for _ in 0..8 {
                    frame(&mut app);
                }
                assert!(path.exists(), "notebook screenshot was not written");
                println!("{}", path.display());
                crate::ui::design_preview::bench_notebook_preview(app.world_mut(), mode, false);
                for _ in 0..5 {
                    frame(&mut app);
                }
                assert_eq!(app.world().get::<InteractionMode>(actor), Some(&mode));
            }
            if scenario == "advanced" && label == "desktop-narrow-large-ui" {
                // Falsify the ink-bound check using the original broken state,
                // then restore the production layout without changing source.
                let name = app
                    .world_mut()
                    .query_filtered::<(Entity, &Text), With<ui::ReagentName>>()
                    .iter(app.world())
                    .find(|(_, t)| t.0 == "Synthflesh")
                    .map(|(e, _)| e)
                    .unwrap();
                app.world_mut()
                    .get_mut::<TextLayout>(name)
                    .unwrap()
                    .linebreak = bevy::text::LineBreak::NoWrap;
                for _ in 0..4 {
                    frame(&mut app);
                }
                let broken = validate(app.world_mut(), width as f32, height as f32, fov, scale);
                assert!(
                    broken
                        .as_ref()
                        .is_err_and(|e| e.contains("reagent name runs into its amount")),
                    "unwrapped reagent name must fail: {broken:?}"
                );
                app.world_mut()
                    .get_mut::<TextLayout>(name)
                    .unwrap()
                    .linebreak = bevy::text::LineBreak::WordOrCharacter;
                for _ in 0..4 {
                    frame(&mut app);
                }
                assert!(validate(app.world_mut(), width as f32, height as f32, fov, scale).is_ok());
            }
        }
    }
    // Model-only views expose crossings that the operating camera or cards
    // could hide. These are the same production apparatus, with both sizes of
    // glassware and all three actual liquid routes shown active.
    *app.world_mut().get_mut::<InteractionMode>(actor).unwrap() = InteractionMode::Roaming;
    app.world_mut().resource_mut::<UiScale>().0 = 1.0;
    {
        let mut state = app.world_mut().get_mut::<BenchState>(bench).unwrap();
        state.flowing = [Units::from_f64(0.1); 3];
        state.flow_colors = [[0.12, 0.22, 0.25], [0.92, 0.57, 0.22], [0.8, 0.26, 0.36]];
        state.feeds[0].running = true;
        state.feeds[1].running = true;
        state.collection.running = true;
    }
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&image)
        .unwrap()
        .resize(Extent3d {
            width: 1600,
            height: 1000,
            depth_or_array_layers: 1,
        });
    let camera = app
        .world_mut()
        .query_filtered::<Entity, With<crate::player::PlayerCamera>>()
        .single(app.world())
        .unwrap();
    if let Projection::Perspective(p) = app
        .world_mut()
        .get_mut::<Projection>(camera)
        .unwrap()
        .into_inner()
    {
        p.fov = 45.0_f32.to_radians();
    }
    let target = Vec3::new(0.0, 1.32, 0.0);
    for (name, eye, up) in [
        ("front", Vec3::new(0.0, 1.75, 2.75), Vec3::Y),
        ("end", Vec3::new(2.65, 1.65, 0.20), Vec3::Y),
        ("overhead", Vec3::new(0.0, 4.10, 0.08), Vec3::NEG_Z),
    ] {
        *app.world_mut().get_mut::<Transform>(camera).unwrap() =
            Transform::from_translation(eye).looking_at(target, up);
        for _ in 0..10 {
            frame(&mut app);
        }
        let path = output.join(format!("bench-piping-{name}.png"));
        app.world_mut()
            .spawn(Screenshot::image(image.clone()))
            .observe(save_to_disk(path.clone()));
        for _ in 0..8 {
            frame(&mut app);
        }
        assert!(path.exists());
        println!("{}", path.display());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn validate(
    world: &mut World,
    width: f32,
    height: f32,
    fov: f32,
    scale: f32,
) -> Result<(), String> {
    let panels: Vec<_> = world
        .query::<(&ui::StationCard, &ComputedNode, &UiGlobalTransform)>()
        .iter(world)
        .map(|(card, node, at)| (card.0, Rect::from_center_size(at.translation, node.size())))
        .collect();
    if panels.len() != 4 {
        return Err(format!("expected four station cards, got {}", panels.len()));
    }
    let previews = world
        .query::<(&crate::ui::InstrumentGlass, &ComputedNode, &UiGlobalTransform)>()
        .iter(world)
        .map(|(shape, node, at)| (*shape, Rect::from_center_size(at.translation, node.size())))
        .collect::<Vec<_>>();
    let bounds = |shape| previews.iter().find_map(|(glass, bounds)| (*glass == shape).then_some(*bounds));
    let (Some(cylinder), Some(beaker)) = (
        bounds(crate::ui::InstrumentGlass::Cylinder),
        bounds(crate::ui::InstrumentGlass::Beaker),
    ) else {
        return Err("missing Catalyst bed cylinder or Reactor beaker".into());
    };
    if cylinder.max.y >= beaker.min.y || cylinder.size().min_element() <= 0.0 || beaker.size().min_element() <= 0.0 {
        return Err(format!("Catalyst bed and Reactor previews must stack vertically: {cylinder:?} / {beaker:?}"));
    }
    if (cylinder.center().x - beaker.center().x).abs() > 0.5 {
        return Err(format!(
            "Catalyst bed and Reactor previews must share a centerline: {cylinder:?} / {beaker:?}"
        ));
    }
    let keepout: Vec<_> = world
        .query_filtered::<(&ComputedNode, &UiGlobalTransform), Or<(
            With<ui::StationCard>,
            With<ui::UtilityBar>,
            With<ui::InventoryDock>,
        )>>()
        .iter(world)
        .map(|(node, at)| Rect::from_center_size(at.translation, node.size()))
        .collect();
    for (i, (socket, rect)) in panels.iter().enumerate() {
        if rect.min.min_element() < -1.0 || rect.max.x > width + 1.0 || rect.max.y > height + 1.0 {
            return Err(format!("{socket:?} card outside viewport: {rect:?}"));
        }
        for (other, second) in &panels[i + 1..] {
            if rect.intersect(*second).size().min_element() > 0.5 {
                return Err(format!(
                    "{socket:?} card overlaps {other:?}: {rect:?} / {second:?}"
                ));
            }
        }
    }
    for (socket, rect) in &panels {
        for other in &keepout {
            if rect != other && rect.intersect(*other).size().min_element() > 0.5 {
                return Err(format!(
                    "{socket:?} card overlaps another panel: {rect:?} / {other:?}"
                ));
            }
        }
    }
    for pair in BenchSocket::ALL.windows(2) {
        let a = panels.iter().find(|(s, _)| *s == pair[0]).unwrap().1;
        let b = panels.iter().find(|(s, _)| *s == pair[1]).unwrap().1;
        if a.max.x > b.min.x + 1.0 {
            return Err("station order changed".into());
        }
    }
    let obstacles: Vec<_> = world.query_filtered::<(&ComputedNode,&UiGlobalTransform),With<crate::ui::projected::AvoidProjected>>()
        .iter(world).filter(|(n,_)| n.size().min_element() > 0.0)
        .map(|(n,t)| Rect::from_center_size(t.translation,n.size())).collect();
    let (camera,global,projection) = world.query_filtered::<(&Camera,&GlobalTransform,&Projection),With<crate::player::PlayerCamera>>()
        .single(world).map(|(c,g,p)| (c.clone(),*g,p.clone())).unwrap();
    let Projection::Perspective(projection) = projection else {
        unreachable!()
    };
    if (projection.fov - fov.to_radians()).abs() > 0.0001 {
        return Err("camera changed the player's FOV".into());
    }
    if (global.forward().y + super::layout::PITCH.sin()).abs() > 0.0001 {
        return Err("camera lost its 12 degree profile".into());
    }
    let bench = world
        .query_filtered::<(Entity, &Transform), With<BenchState>>()
        .single(world)
        .map(|(e, t)| (e, *t))
        .unwrap();
    let mounted: Vec<_> = world
        .query::<(&InBench, &Container)>()
        .iter(world)
        .map(|(s, c)| (s.socket, c.kind))
        .collect();
    for socket in BenchSocket::ALL {
        let kind = mounted
            .iter()
            .find(|(s, _)| *s == socket)
            .map_or(ContainerKind::LargeBeaker, |(_, k)| *k);
        let (radius, vessel_height) = kind.dimensions();
        let center = bench.1.translation + socket.vessel_offset(kind);
        let mut bounds = Rect {
            min: Vec2::splat(f32::INFINITY),
            max: Vec2::splat(f32::NEG_INFINITY),
        };
        for x in [-radius, radius] {
            for y in [-vessel_height * 0.5, vessel_height * 0.5] {
                for z in [-radius, radius] {
                    let point = camera
                        .world_to_viewport(&global, center + Vec3::new(x, y, z))
                        .map_err(|e| format!("projection failed: {e:?}"))?;
                    bounds.min = bounds.min.min(point);
                    bounds.max = bounds.max.max(point);
                }
            }
        }
        if bounds.min.min_element() < 1.0
            || bounds.max.x > width - 1.0
            || bounds.max.y > height - 1.0
        {
            return Err(format!("{socket:?} vessel outside viewport: {bounds:?}"));
        }
        for rect in keepout.iter().chain(obstacles.iter()) {
            if bounds.intersect(*rect).size().min_element() > 0.5 {
                return Err(format!("{socket:?} vessel covered: {bounds:?} by {rect:?}"));
            }
        }
        let card = panels.iter().find(|(s, _)| *s == socket).unwrap().1;
        if card.min.y < bounds.max.y + 4.0 {
            return Err(format!("{socket:?} card is above its vessel"));
        }
    }
    for (text,node,layout) in world.query_filtered::<(&Text,&ComputedNode,&bevy::text::TextLayoutInfo),With<ui::ReagentName>>().iter(world) {
        if layout.glyphs.iter().any(|glyph| glyph.position.x > node.size().x + 2.0) {
            return Err(format!("reagent name runs into its amount: {} (column width {})",text.0,node.size().x));
        }
    }
    for (text, node, at, entity) in world
        .query::<(&Text, &ComputedNode, &UiGlobalTransform, Entity)>()
        .iter(world)
    {
        if text.0.is_empty() || node.size().min_element() == 0.0 {
            continue;
        }
        let mut parent = entity;
        let mut composition = false;
        let mut station = None;
        for _ in 0..64 {
            if world.get::<ui::Contents>(parent).is_some() {
                composition = true;
                break;
            }
            if let Some(card) = world.get::<ui::StationCard>(parent) {
                station = panels.iter().find_map(|(socket, rect)| (*socket == card.0).then_some(*rect));
                break;
            }
            let Some(p) = world.get::<ChildOf>(parent) else {
                break;
            };
            parent = p.parent();
        }
        if composition {
            continue;
        }
        let rect = Rect::from_center_size(at.translation, node.size());
        if let Some(card) = station {
            let primary = matches!(text.0.as_str(),
                "Add reagent" | "Add catalyst" | "Pour batch" | "Conditions" | "Open feed" | "Stop feed" | "Load" | "Swap" | "Eject" | "Collect" | "Stop collection");
            if primary && (rect.min.cmplt(card.min - Vec2::ONE).any()
                || rect.max.cmpgt(card.max + Vec2::ONE).any())
            {
                return Err(format!("primary control clipped: {}", text.0));
            }
            if matches!(text.0.as_str(), "Pour batch" | "Conditions") && rect.min.y < beaker.max.y {
                return Err(format!("{} must sit below the Reactor beaker", text.0));
            }
            continue;
        }
        if rect.min.min_element() < -1.0 || rect.max.x > width + 1.0 || rect.max.y > height + 1.0 {
            return Err(format!("text outside viewport: {} {rect:?}", text.0));
        }
    }
    for (node, pickable) in world
        .query_filtered::<(&ComputedNode, &Pickable), With<ui::Root>>()
        .iter(world)
    {
        if pickable.should_block_lower || pickable.is_hoverable || node.size().x < width - 1.0 {
            return Err("transparent root intercepts input".into());
        }
    }
    for node in world
        .query_filtered::<&ComputedNode, With<Button>>()
        .iter(world)
    {
        if node.size().y > 0.0 && node.size().y < 28.0 * scale - 1.0 {
            return Err(format!("control too short: {:?}", node.size()));
        }
    }
    Ok(())
}

pub(super) fn frame(app: &mut App) {
    app.update();
    app.world()
        .resource::<RenderDevice>()
        .wgpu_device()
        .poll(PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
}
