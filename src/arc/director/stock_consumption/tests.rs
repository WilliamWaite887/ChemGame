use std::{collections::HashMap, time::Duration};

use chem_sim::{ChemData, Solution};

use super::*;
use crate::arc::director::{GRACE_AGE_SECONDS, GRACE_DELIVERIES};
use crate::orders::{Department, Remedy};
use crate::utility_ai::{
    supply::{mark_offline_reserves, run_supplies, STOCK_PER_UNIT},
    AidProvenance, DepartmentProblemDirector, IncidentId, IncidentKind, JobDomain, Normalized,
};

fn fixture() -> App {
    let data = ChemData::from_ron(
        include_str!("../../../../assets/data/chem.reagents.ron"),
        include_str!("../../../../assets/data/chem.reactions.ron"),
    )
    .unwrap();
    let mut knowledge = crate::knowledge::Knowledge::new(&data);
    for reaction in data.reactions.iter() {
        knowledge.learn(reaction.id);
    }
    let mut supplies = DepartmentSupplies::default();
    supplies.restore(&HashMap::from([(
        Department::Botany,
        22.5 * STOCK_PER_UNIT,
    )]));
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<Time<Virtual>>()
        .insert_resource(crate::lab::MapReady)
        .init_resource::<AidIntakes>()
        .init_resource::<BotanyWorkState>()
        .init_resource::<crate::radio::RadioLog>()
        .init_resource::<DepartmentProblemDirector>()
        .add_message::<crate::instability::StabilityEvent>()
        .insert_resource(supplies)
        .insert_resource(ChemDb(data))
        .insert_resource(knowledge)
        .insert_resource(Shift {
            accepting_orders: true,
            station_age_seconds: GRACE_AGE_SECONDS,
            succeeded: GRACE_DELIVERIES,
            ..default()
        })
        .add_systems(Update, (mark_offline_reserves, run_supplies).chain());
    install_soak_stock_consumption(&mut app);
    app
}

fn seconds(app: &mut App, count: u32) {
    for _ in 0..count {
        let world = app.world_mut();
        let dt = if world.resource::<Time<Virtual>>().is_paused() {
            Duration::ZERO
        } else {
            Duration::from_secs(1)
        };
        world.resource_mut::<Time>().advance_by(dt);
        world.resource_mut::<Time<Virtual>>().advance_by(dt);
        app.update();
    }
}

fn amount(app: &App, pilot: PilotStock) -> Units {
    let (department, class) = pilot.category();
    app.world()
        .resource::<DepartmentSupplies>()
        .class_amount(department, class)
}

fn activity(app: &App, pilot: PilotStock) -> PilotStockActivity {
    app.world()
        .resource::<DepartmentSupplies>()
        .pilot_activity(pilot)
}

#[test]
fn no_crew_control_hits_each_low_floor_on_schedule_and_never_causes_a_stockout() {
    let mut app = fixture();
    let (botany, cargo) = (PilotStock::Fertiliser, PilotStock::PackingFoam);
    app.world_mut().resource_mut::<Shift>().succeeded = GRACE_DELIVERIES - 1;
    seconds(&mut app, 300);
    assert_eq!(amount(&app, botany), Units::from_f64(22.5));
    assert_eq!(amount(&app, cargo), Units::whole(20));
    app.world_mut().resource_mut::<Shift>().succeeded = GRACE_DELIVERIES;

    seconds(&mut app, 240);
    assert!(amount(&app, botany) > profile(botany).low);
    seconds(&mut app, 1);
    assert_eq!(amount(&app, botany), profile(botany).low);
    assert_eq!(amount(&app, cargo), Units::whole(20));
    seconds(&mut app, 420);
    assert!(amount(&app, cargo) > profile(cargo).low);
    seconds(&mut app, 2);
    assert_eq!(amount(&app, cargo), profile(cargo).low);
    assert_eq!(amount(&app, botany), profile(botany).low);
    let supplies = app.world().resource::<DepartmentSupplies>();
    for pilot in PilotStock::ALL {
        let (department, _) = pilot.category();
        assert_eq!(supplies.reading(department), StockLevel::Low);
        assert!(!supplies.run_out(department));
        assert!(!supplies.asking(department, 0));
        assert_eq!(activity(&app, pilot).crew, 0);
    }
    let log = app.world().resource::<crate::radio::RadioLog>();
    assert_eq!(
        log.entries
            .iter()
            .filter(|entry| entry.text.contains("packing foam is running low"))
            .count(),
        1
    );
}

#[test]
fn real_use_and_a_simultaneous_partial_refill_are_both_counted() {
    let mut app = fixture();
    seconds(&mut app, 1);
    {
        let mut stock = app.world_mut().resource_mut::<DepartmentSupplies>();
        stock.refill_class(Department::Botany, Remedy::Fertiliser, Units::from_f64(0.5));
        assert!(stock.draw(Department::Botany, STOCK_PER_UNIT));
    }
    seconds(&mut app, 10);
    assert_eq!(amount(&app, PilotStock::Fertiliser), Units::whole(22));
    assert_eq!(activity(&app, PilotStock::Fertiliser).director, 0);
    seconds(&mut app, 10);
    let used = activity(&app, PilotStock::Fertiliser);
    assert_eq!((used.crew, used.landed, used.director), (100, 50, 14));
    assert_eq!(amount(&app, PilotStock::Fertiliser), Units::from_f64(21.86));
}

#[test]
fn busy_pacing_can_bring_a_shelf_to_the_warning_threshold_but_waits_to_cross_it() {
    let mut app = fixture();
    seconds(&mut app, 1);
    let pilot = PilotStock::Fertiliser;
    // Resume an active cycle shortly before its next debit would make the tank Low.
    app.world_mut()
        .resource_mut::<DepartmentSupplies>()
        .restore(&HashMap::from([(Department::Botany, 8.8 * STOCK_PER_UNIT)]));
    app.world_mut().resource_mut::<Shift>().director_phase = DirectorPhase::Busy;
    seconds(&mut app, 20);
    assert_eq!(amount(&app, pilot), Units::from_f64(8.75));
    assert_eq!(
        app.world()
            .resource::<DepartmentSupplies>()
            .reading(Department::Botany),
        StockLevel::Stocked
    );
    app.world_mut().resource_mut::<Shift>().director_phase = DirectorPhase::Routine;
    seconds(&mut app, 10);
    assert_eq!(amount(&app, pilot), profile(pilot).low);
}

#[test]
fn incoming_fertiliser_pauses_the_clock_and_landed_stock_gets_a_full_grace_period() {
    let mut app = fixture();
    seconds(&mut app, 6);
    let mut bottle = Solution::unbounded();
    let _ = bottle.add(
        app.world().resource::<ChemDb>().reagent("ammonia"),
        Units::whole(10),
    );
    app.world_mut()
        .resource_mut::<AidIntakes>()
        .offer(
            JobDomain::Botany,
            AidProvenance {
                contributor: Entity::PLACEHOLDER,
                claimed_label: None,
                offered_at: 6.0,
                domain: JobDomain::Botany,
            },
            bottle,
        )
        .unwrap();
    seconds(&mut app, 100);
    assert_eq!(activity(&app, PilotStock::Fertiliser).director, 0);
    app.world_mut()
        .resource_mut::<DepartmentSupplies>()
        .refill_class(Department::Botany, Remedy::Fertiliser, Units::whole(10));
    seconds(&mut app, 1);
    let saved = app.world().resource::<StockConsumption>().snapshot();
    assert_eq!(saved.target.unwrap().pilot, PilotStock::PackingFoam);
    assert_eq!(
        saved.refill_grace[PilotStock::Fertiliser.index()],
        REFILL_GRACE_SECONDS
    );
    seconds(&mut app, 179);
    assert_eq!(amount(&app, PilotStock::Fertiliser), Units::from_f64(32.5));
}

#[test]
fn pressure_and_pauses_hold_a_due_debit_and_do_not_bank_more_consumption() {
    let mut app = fixture();
    seconds(&mut app, 10);
    let mut campaign = Campaign::new(crate::arc::AntagId::Spy, crate::arc::Mode::Chemist, 0);
    app.insert_resource(campaign.clone());
    seconds(&mut app, 1);
    let before = amount(&app, PilotStock::Fertiliser);
    assert_eq!(before, Units::from_f64(22.5));

    app.world_mut().resource_mut::<Shift>().accepting_orders = false;
    seconds(&mut app, 120);
    app.world_mut().resource_mut::<Shift>().accepting_orders = true;
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    seconds(&mut app, 120);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    app.world_mut().resource_mut::<Shift>().director_phase = DirectorPhase::Peak;
    seconds(&mut app, 30);
    app.world_mut().resource_mut::<Shift>().director_phase = DirectorPhase::Relax;
    seconds(&mut app, 90);
    app.world_mut().resource_mut::<Shift>().director_phase = DirectorPhase::Routine;
    seconds(&mut app, 60);
    assert_eq!(amount(&app, PilotStock::Fertiliser), before);

    app.world_mut().write_message(IncidentCreated {
        id: IncidentId(1),
        kind: IncidentKind::BruteInjury,
        department: JobDomain::Cargo,
        subject: Entity::PLACEHOLDER,
        location: Vec3::ZERO,
        severity: Normalized::new(0.5).unwrap(),
    });
    seconds(&mut app, 61);
    assert_eq!(amount(&app, PilotStock::Fertiliser), before);
    let hazard = app
        .world_mut()
        .spawn(ActiveHazard {
            radius: 1.0,
            remaining: 30.0,
            intensity: 1.0,
            color: (1.0, 1.0, 1.0),
            radiological: false,
        })
        .id();
    seconds(&mut app, 30);
    assert_eq!(amount(&app, PilotStock::Fertiliser), before);
    app.world_mut().despawn(hazard);
    seconds(&mut app, 1);
    assert_eq!(activity(&app, PilotStock::Fertiliser).director, 57);

    // Replacing or adding an arc changes the same roster counter as the first arrival.
    seconds(&mut app, 9);
    campaign.next_id += 1;
    app.insert_resource(campaign);
    seconds(&mut app, 1);
    assert_eq!(activity(&app, PilotStock::Fertiliser).director, 57);
}

#[test]
fn tank_withdrawal_and_midcycle_save_keep_exact_stock_and_residue() {
    let mut app = fixture();
    let water = app.world().resource::<ChemDb>().reagent("water");
    let _ = app
        .world_mut()
        .resource_mut::<BotanyWorkState>()
        .tank_residue
        .add(water, Units::whole(5));
    seconds(&mut app, 11);
    assert_eq!(activity(&app, PilotStock::Fertiliser).director, 57);
    assert_eq!(
        app.world()
            .resource::<BotanyWorkState>()
            .tank_residue
            .volume_of(water),
        Units::from_f64(4.87)
    );

    seconds(&mut app, 4);
    let saved = app.world().resource::<StockConsumption>().snapshot();
    let text = ron::to_string(&saved).unwrap();
    let mut reloaded = fixture();
    let original_stock = app.world().resource::<DepartmentSupplies>();
    let mut restored_stock = reloaded.world_mut().resource_mut::<DepartmentSupplies>();
    restored_stock.restore(&original_stock.snapshot());
    restored_stock.restore_classes(&original_stock.snapshot_classes());
    reloaded
        .world_mut()
        .insert_resource(app.world().resource::<BotanyWorkState>().clone());
    reloaded
        .world_mut()
        .resource_mut::<StockConsumption>()
        .restore(ron::from_str(&text).unwrap(), None);
    seconds(&mut app, 60);
    seconds(&mut reloaded, 60);
    assert_eq!(
        amount(&app, PilotStock::Fertiliser),
        amount(&reloaded, PilotStock::Fertiliser)
    );
    assert_eq!(
        app.world().resource::<StockConsumption>().snapshot(),
        reloaded.world().resource::<StockConsumption>().snapshot()
    );
    assert_eq!(
        app.world().resource::<BotanyWorkState>().tank_residue,
        reloaded.world().resource::<BotanyWorkState>().tank_residue
    );
}
