//! Medical's shelf is its only supply resource. Requests come from missing
//! treatment classes; the chemist chooses which effective medicine to supply.

use std::collections::HashMap;

use bevy::prelude::*;
use chem_sim::{Solution, Units};

use super::aid::{AidIntakes, AidProvenance, StockLevel};
use super::jobs::JobDomain;
use super::medical::{MedicalCaseLedger, MedicalCaseStatus};
use crate::chem_data::ChemDb;
use crate::crew::{AvailableResidents, CrewMember};
use crate::order_intake::{Intake, PendingOrder};
use crate::orders::{CarryingFulfillment, Need, Order, Remedy};

#[cfg(debug_assertions)]
mod playtest;

pub(crate) const DOSE: Units = Units::whole(5);
pub(crate) const RESTOCK: Units = Units::whole(30);
pub(crate) const CLASSES: [(Need, super::IncidentKind, &str, &str); 5] = [
    (Need::Burns, super::IncidentKind::Burn, "Burns", "kelotane"),
    (
        Need::Bleeding,
        super::IncidentKind::BruteInjury,
        "Trauma",
        "bicaridine",
    ),
    (
        Need::Poisoning,
        super::IncidentKind::Poisoning,
        "Poison",
        "dylovene",
    ),
    (
        Need::Breathing,
        super::IncidentKind::Suffocation,
        "Breathing",
        "dexalin",
    ),
    (
        Need::Concussion,
        super::IncidentKind::HeadInjury,
        "Concussion",
        "mannitol",
    ),
];

#[derive(Resource, Default)]
pub(crate) struct MedicalIncoming {
    /// Open or carried window requests, for deciding whether to send someone else.
    pub expected: HashMap<Need, Units>,
    /// Actual bottles on their way from the window, for reserving shelf room.
    pub carried: HashMap<Need, Units>,
}

#[derive(Resource, Default)]
struct StockRequests {
    asks: super::remedies::Asks,
    last: HashMap<Need, StockLevel>,
}

pub(crate) fn stock_need(order: &Order) -> Option<Need> {
    match order.remedy {
        Some(Remedy::Stock(need)) => Some(need),
        _ => None,
    }
}

pub(crate) fn seed_starter_stock(intakes: &mut AidIntakes, db: &ChemDb) {
    // Called only on the no-progress-file path, never on restore or reset.
    // One dose a class: a fresh career opens with Medical's shelf low, so
    // stocking it is the first job before the first shift.
    for (_, _, _, key) in CLASSES {
        let mut contents = Solution::unbounded();
        let _ = contents.add(db.reagent(key), DOSE);
        let Ok(id) = intakes.offer(
            JobDomain::Medical,
            AidProvenance {
                contributor: Entity::PLACEHOLDER,
                claimed_label: Some(db.reagents.get(db.reagent(key)).name.clone()),
                offered_at: 0.0,
                domain: JobDomain::Medical,
            },
            contents,
        ) else {
            continue;
        };
        let _ = intakes.assess(id, Ok(()));
        intakes.mark_ordered(id);
        intakes.shelve_settled();
    }
}

pub(super) fn register(app: &mut App) {
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--medical-playtest") {
        playtest::install(app);
    }
    app.init_resource::<MedicalIncoming>()
        .init_resource::<StockRequests>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            |mut incoming: ResMut<MedicalIncoming>, mut requests: ResMut<StockRequests>| {
                *incoming = default();
                *requests = default();
            },
        )
        .add_systems(
            Update,
            (update_incoming, ask_for_stock, announce_shortages)
                .chain()
                .in_set(super::UtilityAiSet::BuildContext)
                .after(super::medical::open_cases_from_incidents)
                .run_if(crate::net::is_authority)
                .run_if(crate::session::career_session)
                .run_if(in_state(crate::AppState::Playing)),
        );
}

fn update_incoming(
    pending: Query<&PendingOrder>,
    orders: Query<&Order>,
    carried: Query<&CarryingFulfillment>,
    containers: Query<(&crate::containers::Container, Option<&crate::labels::Label>)>,
    db: Option<Res<ChemDb>>,
    mut incoming: ResMut<MedicalIncoming>,
) {
    let Some(db) = db else { return };
    let mut next = HashMap::new();
    for order in pending.iter().map(|p| &p.order).chain(orders.iter()) {
        if let Some(need) = stock_need(order) {
            *next.entry(need).or_insert(Units::ZERO) += order.amount;
        }
    }
    let mut traveling = HashMap::new();
    for delivery in &carried {
        if let Some(need) = delivery.stock {
            if let Ok((container, label)) = containers.get(delivery.container) {
                let volume = container.solution.total_volume();
                let mut labelled = false;
                if let Some(label) = label {
                    for (class, kind, ..) in CLASSES {
                        if super::medical::label_treats(&db, &label.0, kind) {
                            *traveling.entry(class).or_insert(Units::ZERO) += volume;
                            labelled = true;
                        }
                    }
                }
                if !labelled {
                    *traveling.entry(need).or_insert(Units::ZERO) += volume;
                }
            }
        }
    }
    for (&need, &amount) in &traveling {
        *next.entry(need).or_insert(Units::ZERO) += amount;
    }
    if incoming.expected != next || incoming.carried != traveling {
        *incoming = MedicalIncoming {
            expected: next,
            carried: traveling,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn ask_for_stock(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    intakes: Res<AidIntakes>,
    incoming: Res<MedicalIncoming>,
    supplies: Option<Res<super::supply::DepartmentSupplies>>,
    cases: Res<MedicalCaseLedger>,
    mut state: ResMut<StockRequests>,
    asking: Query<(), Or<(With<PendingOrder>, With<Order>, With<CarryingFulfillment>)>>,
    crew: Query<&CrewMember>,
    pending_world: Option<Res<crate::world_state::PendingWorldState>>,
    shift: Option<Res<crate::orders::Shift>>,
    mut intake: Intake,
    mut residents: AvailableResidents,
) {
    let Some(db) = db else { return };
    if shift
        .as_deref()
        .is_some_and(|shift| !shift.accepting_orders)
    {
        return;
    }
    // One replenishment trip at a time. A patient who is waiting for treatment
    // gets the next available worker and counter reservation first.
    if pending_world
        .as_deref()
        .is_some_and(|pending| pending.has_medical_stock_orders())
    {
        return;
    }
    if incoming
        .expected
        .values()
        .any(|amount| amount.is_positive())
        || cases.active().any(|case| {
            matches!(
                case.status,
                MedicalCaseStatus::AwaitingResponder
                    | MedicalCaseStatus::Transporting { .. }
                    | MedicalCaseStatus::Admitted { .. }
                    | MedicalCaseStatus::NeedsTreatment
                    | MedicalCaseStatus::TreatmentRequested { .. }
            )
        })
    {
        return;
    }
    // Only a class with no complete dose left: until then the desk's low
    // warning and the supply intake leave stocking it to the chemist.
    let readings = super::medical::shelf_readiness(&intakes, &db);
    for reading in readings.into_iter().filter(|reading| reading.doses == 0) {
        let Some((need, _, _, key)) = CLASSES.iter().find(|entry| entry.2 == reading.injury) else {
            continue;
        };
        let department = crate::orders::Department::Medical;
        let class = Remedy::Stock(*need);
        if supplies.as_ref().is_some_and(|supplies| !supplies.class_online(department, class))
            || intakes.incoming_for(
                department,
                class,
                time.elapsed_secs() - super::aid::COLLECTION_GRACE_SECONDS,
                &db,
            ) >= DOSE
        {
            continue;
        }
        let request = format!("medical:stock:{}", need.label());
        if !state.asks.ready(
            &request,
            time.elapsed_secs(),
            super::remedies::RETRY_SECONDS,
            |entity| asking.contains(entity),
        ) {
            continue;
        }
        let medicine = match need {
            Need::Burns => "burn medicine",
            Need::Bleeding => "trauma medicine",
            Need::Poisoning => "poison treatment",
            Need::Breathing => "breathing medicine",
            _ => "concussion medicine",
        };
        let order = Order {
            reagent: db.reagent(key), specific: false, minimum_purity: 0.0,
            amount: RESTOCK,
            plea: format!("We need more {medicine}. Please send 30u for Medical's shelf; choose the treatment you want to supply."),
            patience: 300.0, waited: 0.0, remedy: Some(Remedy::Stock(*need)),
            preferred_form: None,
        };
        if let Some(worker) = super::remedies::send_tech(
            &mut commands,
            &mut intake,
            &mut residents,
            &crew,
            "Medical",
            order,
            request.clone(),
            "medicine restock",
        ) {
            state.asks.sent(
                &request,
                worker,
                time.elapsed_secs(),
                super::remedies::RETRY_SECONDS,
            );
        }
        break;
    }
}

fn announce_shortages(
    intakes: Res<AidIntakes>,
    db: Option<Res<ChemDb>>,
    mut state: ResMut<StockRequests>,
    mut radio: Option<ResMut<crate::radio::RadioLog>>,
) {
    let Some(db) = db else { return };
    for reading in super::medical::shelf_readiness(&intakes, &db) {
        let Some((need, ..)) = CLASSES.iter().find(|entry| entry.2 == reading.injury) else {
            continue;
        };
        let previous = state.last.insert(*need, reading.level);
        if previous.is_some_and(|was| reading.level < was) {
            if let Some(radio) = radio.as_mut() {
                radio.push(
                    crate::radio::RadioEntry::new(
                        crate::radio::RadioChannel::Medical,
                        format!(
                            "{} medicine is {}. {} complete doses left.",
                            reading.injury,
                            reading.level.label(),
                            reading.doses
                        ),
                    )
                    .speaker("Medical Desk".to_string())
                    .negative(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    #[test]
    fn starter_medicine_is_five_real_saved_batches_and_reload_preserves_use() {
        let db = db();
        let mut stock = AidIntakes::default();
        seed_starter_stock(&mut stock, &db);
        let readings = super::super::medical::shelf_readiness(&stock, &db);
        assert_eq!(readings.len(), 5);
        assert!(
            readings
                .iter()
                .all(|reading| reading.doses == 1 && reading.level == StockLevel::Low),
            "a fresh career opens with every class one casualty from empty"
        );
        let kelotane = stock
            .shelf(JobDomain::Medical)
            .find(|batch| batch.provenance.claimed_label.as_deref() == Some("Kelotane"))
            .unwrap()
            .id;
        assert_eq!(
            stock.take_dose(kelotane, DOSE).unwrap().total_volume(),
            DOSE
        );
        let saved = ron::to_string(&stock.snapshot()).unwrap();
        let mut restored = AidIntakes::default();
        restored.restore(
            &ron::from_str::<Vec<super::super::AidRecord>>(&saved).unwrap(),
            Entity::PLACEHOLDER,
        );
        restored.restore(
            &ron::from_str::<Vec<super::super::AidRecord>>(&saved).unwrap(),
            Entity::PLACEHOLDER,
        );
        // The used-up Kelotane bottle is finished, so it is not saved.
        let readings = super::super::medical::shelf_readiness(&restored, &db);
        assert_eq!(restored.shelf(JobDomain::Medical).count(), 4);
        assert_eq!(readings[0].injury, "Burns");
        assert_eq!(readings[0].level, StockLevel::Out);
    }

    #[test]
    fn partial_and_shared_bottles_never_invent_complete_doses() {
        let db = db();
        let mut stock = AidIntakes::default();
        let mut contents = Solution::unbounded();
        let _ = contents.add(db.reagent("tricordrazine"), Units::from_f64(14.0));
        let id = stock
            .offer(
                JobDomain::Medical,
                AidProvenance {
                    contributor: Entity::PLACEHOLDER,
                    claimed_label: Some("Tricordrazine".into()),
                    offered_at: 0.0,
                    domain: JobDomain::Medical,
                },
                contents,
            )
            .unwrap();
        stock.assess(id, Ok(())).unwrap();
        stock.mark_ordered(id);
        stock.shelve_settled();
        let before = super::super::medical::shelf_readiness(&stock, &db);
        assert!(before[..4].iter().all(|reading| reading.doses == 2
            && reading.partial == Units::whole(4)
            && reading.shared));
        assert_eq!(before[4].doses, 0);
        stock.take_dose(id, DOSE).unwrap();
        let after = super::super::medical::shelf_readiness(&stock, &db);
        assert!(after[..4]
            .iter()
            .all(|reading| reading.doses == 1 && reading.remaining == Units::whole(9)));
        assert_eq!(
            stock.get(id).unwrap().contents.total_volume(),
            Units::whole(9)
        );
        stock.take_dose(id, DOSE).unwrap();
        let partial = super::super::medical::shelf_readiness(&stock, &db);
        assert!(partial[..4].iter().all(|reading| reading.doses == 0
            && reading.level == StockLevel::Out
            && reading.partial == Units::whole(4)));
    }

    #[test]
    fn a_shared_bottle_reads_full_over_a_full_class_and_drains_every_class() {
        let db = db();
        let mut stock = AidIntakes::default();
        let mut shelve = |key: &str, label: &str, amount| {
            let mut contents = Solution::unbounded();
            let _ = contents.add(db.reagent(key), Units::whole(amount));
            let id = stock
                .offer(
                    JobDomain::Medical,
                    AidProvenance {
                        contributor: Entity::PLACEHOLDER,
                        claimed_label: Some(label.into()),
                        offered_at: 0.0,
                        domain: JobDomain::Medical,
                    },
                    contents,
                )
                .unwrap();
            stock.assess(id, Ok(())).unwrap();
            stock.mark_ordered(id);
            stock.shelve_settled();
            id
        };
        shelve("kelotane", "Kelotane", 30);
        let tricord = shelve("tricordrazine", "Tricordrazine", 30);
        let full = super::super::medical::shelf_readiness(&stock, &db);
        assert!(full[..4]
            .iter()
            .all(|reading| reading.remaining == RESTOCK && reading.doses == 6));
        stock.take_dose(tricord, Units::whole(10)).unwrap();
        let used = super::super::medical::shelf_readiness(&stock, &db);
        assert_eq!(used[0].remaining, RESTOCK, "Burns still holds 50u of medicine");
        assert!(used[1..4]
            .iter()
            .all(|reading| reading.remaining == Units::whole(20) && reading.doses == 4));
    }

    fn demand_app() -> App {
        let mut app = App::new();
        let db = db();
        let mut stock = AidIntakes::default();
        // Two doses a class: a stocked shelf, which asks for nothing.
        seed_starter_stock(&mut stock, &db);
        seed_starter_stock(&mut stock, &db);
        app.insert_resource(db)
            .insert_resource(stock)
            .init_resource::<Time>()
            .init_resource::<MedicalIncoming>()
            .init_resource::<StockRequests>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<crate::order_intake::IntakeState>()
            .add_systems(Update, (update_incoming, ask_for_stock).chain());
        app.world_mut().spawn((
            CrewMember {
                name: "Dr. Vance".into(),
                role: "Medical".into(),
            },
            crate::crew::StationResident,
            crate::crew::Ambient::new(0.0),
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
        ));
        app
    }

    #[test]
    fn an_emptied_class_creates_one_restock_request_and_counts_incoming() {
        let mut app = demand_app();
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&PendingOrder>()
                .iter(app.world())
                .count(),
            0
        );
        let burns: Vec<_> = app
            .world()
            .resource::<AidIntakes>()
            .shelf(JobDomain::Medical)
            .filter(|batch| batch.provenance.claimed_label.as_deref() == Some("Kelotane"))
            .map(|batch| batch.id)
            .collect();
        // One dose left is low, which is the chemist's to restock from the
        // box: nobody asks.
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .take_dose(burns[0], DOSE)
            .unwrap();
        app.update();
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&PendingOrder>()
                .iter(app.world())
                .count(),
            0
        );
        // Empty sends Medical to the window.
        for id in &burns[1..] {
            app.world_mut()
                .resource_mut::<AidIntakes>()
                .take_dose(*id, DOSE)
                .unwrap();
        }
        app.update();
        app.update();
        let mut query = app.world_mut().query::<&PendingOrder>();
        let pending: Vec<_> = query.iter(app.world()).collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(stock_need(&pending[0].order), Some(Need::Burns));
        assert_eq!(
            pending[0].context.source,
            crate::order_intake::RequestSource::MedicalStock
        );
        assert!(pending[0].order.plea.contains("more burn medicine"));
        assert!(!pending[0].order.plea.contains("Kelotane"));
        assert_eq!(
            app.world().resource::<MedicalIncoming>().expected[&Need::Burns],
            RESTOCK
        );
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world_mut()
                .query::<&PendingOrder>()
                .iter(app.world())
                .count(),
            1
        );
    }
}
