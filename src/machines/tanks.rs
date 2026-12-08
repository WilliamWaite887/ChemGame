//! Stock tanks: where mastered chemistry is kept.
//!
//! Each mastered ingredient lets Tech Lindqvist hang one more tank on the
//! manifold above the glassware rack. A tank is an ordinary [`Container`]:
//! whatever goes in reacts, cools and comes back out proportionally, so a
//! careless fill spoils the stock. Either ChemMaster fills, draws from and
//! drains every tank through its loaded beaker.

use super::*;

/// Bays on the manifold, and so the most tanks a lab can own.
pub const TANK_BAYS: u8 = 4;
/// On the old standing scale (`shift::PRICE_SCALE`). First pass.
pub(crate) const TANK_COST: i32 = 6;

#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize, MapEntities)]
pub struct StockTank {
    /// The glassware rack whose manifold it hangs on.
    #[entities]
    pub rack: Entity,
    pub bay: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TankOp {
    /// The ChemMaster's transfer volume, tank into the loaded beaker.
    Draw,
    /// The whole loaded beaker into the tank, as much as fits.
    Fill,
    /// Pours the tank away.
    Drain,
}

#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct TankRequested {
    pub turn: u64,
    #[entities]
    pub machine: Entity,
    #[entities]
    pub tank: Entity,
    pub op: TankOp,
}

/// How many tanks mastery allows: one per mastered ingredient.
pub fn allowed(mastery: &crate::knowledge::mastery::Mastery) -> usize {
    mastery.count().min(TANK_BAYS as usize)
}

/// A bay's centre from the rack's root: one row against the wall, above the
/// shelves.
fn bay_offset(bay: u8) -> Vec3 {
    let (radius, height) = ContainerKind::StockTank.dimensions();
    let pitch = crate::lab::RACK.x / TANK_BAYS as f32;
    Vec3::new(
        (bay as f32 + 0.5) * pitch - crate::lab::RACK.x * 0.5,
        crate::lab::RACK.y * 0.5 + 0.08 + height * 0.5,
        -crate::lab::RACK.z * 0.5 + radius + 0.02,
    )
}

/// Hangs a new, empty tank in the first bay of `rack` not in `owned`, and
/// returns that bay.
pub(crate) fn hang_tank(
    commands: &mut Commands,
    rack: Entity,
    at: &Transform,
    owned: &[u8],
) -> Option<u8> {
    let bay = (0..TANK_BAYS).find(|bay| !owned.contains(bay))?;
    let tank = crate::containers::spawn_container(
        commands,
        ContainerKind::StockTank,
        at.transform_point(bay_offset(bay)),
    );
    commands.entity(tank).insert(StockTank { rack, bay });
    Some(bay)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_tank(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut requests: MessageReader<FromClient<TankRequested>>,
    mut fired: MessageWriter<ReactionsFired>,
    machines: Query<(&Machine, &DispenseAmount, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    (bodies, bloodstreams): (Query<&crate::body::Body>, Query<&crate::body::Bloodstream>),
    slotted: Query<(Entity, &InSlot)>,
    tanks: Query<(), With<StockTank>>,
    mut containers: Query<&mut Container>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    for request in requests.read() {
        let Ok((machine, amount, at)) = machines.get(request.machine) else {
            continue;
        };
        let Some(player) = authorized_machine_actor(
            request.client_id,
            request.turn,
            Some(machine),
            &[MachineKind::ChemMaster5000],
            &chemists,
            &bodies,
            &bloodstreams,
        ) else {
            continue;
        };
        if !tanks.contains(request.tank) {
            continue;
        }
        if request.op == TankOp::Drain {
            if let Ok(mut tank) = containers.get_mut(request.tank) {
                if !tank.solution.is_empty() {
                    tank.solution.clear();
                    emit_world_sfx(&mut sounds, Sfx::BufferTransfer, at.translation);
                }
            }
            continue;
        }
        let Some(beaker) = slotted_container(request.machine, &slotted) else {
            continue;
        };
        let (from, to) = match request.op {
            TankOp::Draw => (request.tank, beaker),
            _ => (beaker, request.tank),
        };
        let Ok([mut source, mut destination]) = containers.get_many_mut([from, to]) else {
            continue;
        };
        let wanted = match request.op {
            TankOp::Draw => amount.0,
            _ => source.solution.total_volume(),
        };
        let moving = wanted
            .min(source.solution.total_volume())
            .min(destination.solution.available_volume());
        if !moving.is_positive() {
            continue;
        }
        // An ordinary pour both ways: what meets in the tank or the beaker
        // reacts there, explosions included.
        let (mut moved, source_report) = source.mutate(&db, |solution| solution.split(moving));
        let (_, report) = destination.mutate(&db, |solution| {
            let volume = moved.total_volume();
            let _ = moved.transfer_to(solution, volume);
        });
        for (entity, report) in [(from, source_report), (to, report)] {
            if let Some(message) = ReactionsFired::from_report(entity, &report) {
                fired.write(message);
            }
        }
        crate::containers::note_loader(&mut commands, to, player);
        emit_world_sfx(&mut sounds, Sfx::DispensePour, at.translation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_replicon::prelude::ClientId;

    fn app() -> (App, Entity, Entity, Entity) {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let mut app = App::new();
        app.insert_resource(ChemDb(data))
            .add_message::<FromClient<TankRequested>>()
            .add_message::<ReactionsFired>()
            .add_systems(Update, handle_tank);
        let chemmaster = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ChemMaster5000),
                DispenseAmount(Units::whole(10)),
                Transform::default(),
            ))
            .id();
        let beaker = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::LargeBeaker),
                InSlot(chemmaster),
            ))
            .id();
        let tank = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::StockTank),
                StockTank {
                    rack: Entity::PLACEHOLDER,
                    bay: 0,
                },
            ))
            .id();
        (app, chemmaster, beaker, tank)
    }

    fn send(app: &mut App, machine: Entity, tank: Entity, op: TankOp) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: TankRequested {
                turn: 0,
                machine,
                tank,
                op,
            },
        });
        app.update();
    }

    fn add(app: &mut App, entity: Entity, key: &str, units: i32) {
        app.world_mut().resource_scope(|world, db: Mut<ChemDb>| {
            let id = db.reagent(key);
            let mut container = world.get_mut::<Container>(entity).unwrap();
            let _ = container.mutate(&db, |s| s.add(id, Units::whole(units)));
        });
    }

    fn volume(app: &App, entity: Entity) -> Units {
        app.world()
            .get::<Container>(entity)
            .unwrap()
            .solution
            .total_volume()
    }

    #[test]
    fn a_tank_fills_from_the_beaker_draws_the_transfer_volume_and_drains() {
        let (mut app, chemmaster, beaker, tank) = app();
        add(&mut app, beaker, "bicaridine", 60);
        send(&mut app, chemmaster, tank, TankOp::Fill);
        assert_eq!(volume(&app, tank), Units::whole(60));
        assert_eq!(volume(&app, beaker), Units::ZERO);
        send(&mut app, chemmaster, tank, TankOp::Draw);
        assert_eq!(volume(&app, beaker), Units::whole(10));
        assert_eq!(volume(&app, tank), Units::whole(50));
        send(&mut app, chemmaster, tank, TankOp::Drain);
        assert_eq!(volume(&app, tank), Units::ZERO);
    }

    #[test]
    fn what_meets_in_a_tank_reacts_and_comes_out_mixed() {
        let (mut app, chemmaster, beaker, tank) = app();
        // Inaprovaline is instant: its reactants poured in one at a time must
        // not survive side by side in the tank.
        for key in ["oxygen", "carbon", "sugar"] {
            add(&mut app, beaker, key, 20);
            send(&mut app, chemmaster, tank, TankOp::Fill);
        }
        let product = app.world().resource::<ChemDb>().reagent("inaprovaline");
        let solution = &app.world().get::<Container>(tank).unwrap().solution;
        assert!(solution.volume_of(product).is_positive());
        send(&mut app, chemmaster, tank, TankOp::Draw);
        let drawn = &app.world().get::<Container>(beaker).unwrap().solution;
        assert!(drawn.volume_of(product).is_positive());
    }

    #[test]
    fn mastery_allows_one_tank_per_mastered_ingredient_up_to_the_bays() {
        let mut mastery = crate::knowledge::mastery::Mastery::default();
        assert_eq!(allowed(&mastery), 0);
        for (n, key) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
            mastery.downstream.insert(key.into(), 3);
            assert_eq!(allowed(&mastery), (n + 1).min(TANK_BAYS as usize));
        }
        let (radius, _) = ContainerKind::StockTank.dimensions();
        let pitch = bay_offset(1).x - bay_offset(0).x;
        assert!(pitch > 2.0 * radius, "neighbouring tanks overlap");
        assert!(bay_offset(TANK_BAYS - 1).x + radius <= crate::lab::RACK.x * 0.5);
        let top = bay_offset(0).y + ContainerKind::StockTank.dimensions().1 * 0.5;
        assert!(top + crate::lab::RACK.y * 0.5 < crate::lab::ROOM_HEIGHT);
    }
}
