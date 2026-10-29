//! Medical's shelf is its only supply resource. Requests come from missing
//! treatment classes; the chemist chooses which effective medicine to supply.

use std::collections::HashMap;

use bevy::prelude::*;
use chem_sim::{Damage, DamageKind, ReagentId, Route, Solution, StatusKind, Units};

use super::aid::{AidIntakes, AidProvenance, AidState, StockLevel};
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
pub(crate) struct MedicalIncoming(pub HashMap<Need, Units>);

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

pub(crate) fn class_name(need: Need) -> &'static str {
    CLASSES
        .iter()
        .find(|(n, ..)| *n == need)
        .map_or("Medicine", |entry| entry.2)
}

pub(crate) fn route(need: Need) -> Route {
    match need {
        Need::Burns | Need::Bleeding => Route::Patched,
        _ => Route::Injected,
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
    intakes: Res<AidIntakes>,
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
    for delivery in &carried {
        if let Some(need) = delivery.stock {
            if let Ok((container, label)) = containers.get(delivery.container) {
                let mut labelled = false;
                if let Some(label) = label {
                    for (class, kind, ..) in CLASSES {
                        if super::medical::label_treats(&db, &label.0, kind) {
                            *next.entry(class).or_insert(Units::ZERO) +=
                                container.solution.total_volume();
                            labelled = true;
                        }
                    }
                }
                if !labelled {
                    *next.entry(need).or_insert(Units::ZERO) += container.solution.total_volume();
                }
            }
        }
    }
    for batch in intakes.on_counter(JobDomain::Medical).filter(|batch| {
        matches!(
            batch.state,
            AidState::AwaitingAssessment | AidState::Accepted
        )
    }) {
        if let Some(label) = batch.provenance.claimed_label.as_deref() {
            for (need, kind, ..) in CLASSES {
                if super::medical::label_treats(&db, label, kind) {
                    *next.entry(need).or_insert(Units::ZERO) += batch.contents.total_volume();
                }
            }
        }
    }
    if incoming.0 != next {
        incoming.0 = next;
    }
}

#[allow(clippy::too_many_arguments)]
fn ask_for_stock(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    intakes: Res<AidIntakes>,
    incoming: Res<MedicalIncoming>,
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
    if incoming.0.values().any(|amount| amount.is_positive())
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
    let mut readings = super::medical::shelf_readiness(&intakes, &db);
    readings.sort_by_key(|reading| reading.doses);
    for reading in readings.into_iter().filter(|reading| reading.doses <= 1) {
        let Some((need, _, _, key)) = CLASSES.iter().find(|entry| entry.2 == reading.injury) else {
            continue;
        };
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

/// A pure reference medicine, not a scan of a held bottle. Uses the same
/// exposure and metabolism as real patients, including route and quality.
#[derive(Clone, Debug)]
pub(crate) struct TreatmentRating {
    pub healing: f32,
    pub per_second: f32,
    pub relief_seconds: Option<f32>,
    pub side_effects: Vec<String>,
}

pub(crate) fn treatment_rating(db: &ChemDb, reagent: ReagentId, need: Need) -> TreatmentRating {
    use chem_sim::body::{metabolise, Bloodstream, Vitals, TICK_SECONDS};
    let kind = match need {
        Need::Burns => DamageKind::Burn,
        Need::Bleeding => DamageKind::Brute,
        Need::Breathing => DamageKind::Oxygen,
        _ => DamageKind::Toxin,
    };
    let mut patient = Vitals::default();
    let mut blood = Bloodstream::new();
    if need == Need::Concussion {
        blood.add_status(StatusKind::Concussed, 60.0, 1.0);
    } else {
        patient.apply(Damage::of(kind, Units::whole(60)));
    }
    let mut control = patient;
    let mut control_blood = blood.clone();
    let mut dose = Solution::unbounded();
    let _ = dose.add(reagent, DOSE);
    let exposure = blood.receive(&mut dose, route(need), &mut patient, db);
    let mut healing = (control.damage.get(kind) - patient.damage.get(kind))
        .as_f32()
        .max(0.0);
    let mut relief_at = None;
    let mut control_relief = None;
    let mut side_effects = std::collections::BTreeSet::new();
    if !exposure.contact.is_zero() {
        side_effects.insert("Contact injury".to_string());
    }
    for tick in 1..=30 {
        let before = patient.damage.get(kind);
        let report = metabolise(&mut patient, &mut blood, db);
        let baseline = metabolise(&mut control, &mut control_blood, db);
        let useful = report
            .healed
            .get(kind)
            .min(before + report.harmed.get(kind));
        healing += (useful - baseline.healed.get(kind)).as_f32().max(0.0);
        if !report.harmed.is_zero() {
            side_effects.insert("Causes damage".to_string());
        }
        if !report.overdosing.is_empty() {
            side_effects.insert("5u exceeds safe dose".to_string());
        }
        for (status, _) in blood
            .active_statuses()
            .filter(|(status, _)| status.is_harmful() && *status != StatusKind::Concussed)
        {
            side_effects.insert(status.label().to_string());
        }
        if blood.status(StatusKind::Concussed).remaining <= 0.0 && relief_at.is_none() {
            relief_at = Some(tick as f32 * TICK_SECONDS);
        }
        if control_blood.status(StatusKind::Concussed).remaining <= 0.0 && control_relief.is_none()
        {
            control_relief = Some(tick as f32 * TICK_SECONDS);
        }
    }
    if db
        .reagents
        .get(reagent)
        .after_effects
        .iter()
        .any(|effect| effect.is_harmful())
    {
        side_effects.insert("Adverse after-effects".to_string());
    }
    TreatmentRating {
        healing,
        per_second: healing / 60.0,
        relief_seconds: (need == Need::Concussion)
            .then(|| (control_relief.unwrap_or(60.0) - relief_at.unwrap_or(60.0)).max(0.0)),
        side_effects: side_effects.into_iter().collect(),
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
    fn healing_rating_uses_real_effects_route_and_symptom_recovery() {
        let db = db();
        let kelotane = treatment_rating(&db, db.reagent("kelotane"), Need::Burns);
        let dermaline = treatment_rating(&db, db.reagent("dermaline"), Need::Burns);
        let tricordrazine = treatment_rating(&db, db.reagent("tricordrazine"), Need::Burns);
        assert!(
            dermaline.healing > kelotane.healing,
            "the stronger burn medicine must heal more"
        );
        assert!(
            kelotane.healing > tricordrazine.healing,
            "the generalist is slower"
        );
        assert_eq!(kelotane.per_second, kelotane.healing / 60.0);
        assert_eq!(
            treatment_rating(&db, db.reagent("inaprovaline"), Need::Breathing).healing,
            0.0
        );
        assert!(
            treatment_rating(&db, db.reagent("mannitol"), Need::Concussion)
                .relief_seconds
                .unwrap()
                > 0.0
        );
        assert!(
            !treatment_rating(&db, db.reagent("helbital"), Need::Bleeding)
                .side_effects
                .is_empty()
        );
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
    fn a_consumed_dose_creates_one_class_restock_request_and_counts_incoming() {
        let mut app = demand_app();
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&PendingOrder>()
                .iter(app.world())
                .count(),
            0
        );
        let id = app
            .world()
            .resource::<AidIntakes>()
            .shelf(JobDomain::Medical)
            .find(|batch| batch.provenance.claimed_label.as_deref() == Some("Kelotane"))
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .take_dose(id, DOSE)
            .unwrap();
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
            app.world().resource::<MedicalIncoming>().0[&Need::Burns],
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
