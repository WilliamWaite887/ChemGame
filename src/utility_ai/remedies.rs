//! Engineering asking Chemistry for what a broken thing needs.
//!
//! A fault on Engineering's equipment waits on a [`Remedy`]
//! (`EngineeringAssetState::AwaitingRemedy`). A tech walks to the counter and
//! describes what is wrong with it, never the fix; whatever the chemist hands
//! over that does the job sends Engineering to repair it. Something that does
//! not do the job is said so, and the ask comes round again. Unanswered long
//! enough, Engineering jury-rigs it (`engineering::JURY_RIG_SECONDS`).
//!
//! [`send_tech`] and [`Asks`] are shared with `air::filters`, whose fouled
//! scrubbers ask for a wash the same way, and with `botany`, whose troubled
//! beds and empty nutrient tank ask for what would put them right.

use std::collections::HashMap;

use bevy::prelude::*;
use chem_sim::{Solution, Units};

use super::{EngineeringAssetState, EngineeringWorkState};
use crate::chem_data::ChemDb;
use crate::crew::CrewMember;
use crate::interaction::Interactable;
use crate::orders::{DeliveryReceipt, Order, Remedy, RetainsDelivery};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

/// Request names that settle an Engineering fault: `engineering:<asset id>`.
const REQUEST: &str = "engineering:";
/// Units a fix takes.
pub(crate) const REMEDY_UNITS: i32 = 10;
/// How long a tech waits at the counter, seconds.
pub(crate) const PATIENCE: f32 = 300.0;
/// How long before a turned-away or unanswered tech asks again, seconds.
pub(crate) const RETRY_SECONDS: f32 = 120.0;
/// A fault this severe wants a clean batch.
const SEVERE: f32 = 0.7;
const SEVERE_PURITY: f32 = 0.75;

/// Who is asking for what, and when the next ask may go out, by key.
#[derive(Default)]
pub(crate) struct Asks(HashMap<String, (Option<Entity>, f32)>);

impl Asks {
    /// Whether `key` may send someone now. A tech still waiting with an order
    /// (`asking`) holds it; one who has gone, answered or not, frees it after
    /// `retry` seconds.
    pub(crate) fn ready(
        &mut self,
        key: &str,
        now: f32,
        retry: f32,
        asking: impl Fn(Entity) -> bool,
    ) -> bool {
        let ask = self.0.entry(key.to_string()).or_insert((None, 0.0));
        if let Some(tech) = ask.0 {
            if asking(tech) {
                return false;
            }
            *ask = (None, now + retry);
        }
        now >= ask.1
    }

    /// Try again no sooner than `at`.
    pub(crate) fn later(&mut self, key: &str, at: f32) {
        self.0.entry(key.to_string()).or_insert((None, 0.0)).1 = at;
    }

    pub(crate) fn sent(&mut self, key: &str, tech: Entity, now: f32, retry: f32) {
        self.0.insert(key.to_string(), (Some(tech), now + retry));
    }

    pub(crate) fn forget(&mut self, key: &str) {
        self.0.remove(key);
    }
}

/// Sends home whoever is still waiting to be heard about `request`, now the
/// store it was for no longer needs it. Only restock visits: Aleksy carries
/// the same request for his own reasons. An order already accepted is left
/// to settle the ordinary way, since delivering it still stocks the store.
pub(crate) fn withdraw_restock(
    commands: &mut Commands,
    request: &str,
    visitors: &Query<(Entity, &RetainsDelivery, &crate::order_intake::PendingOrder)>,
) {
    for (visitor, retains, pending) in visitors {
        if retains.request == request
            && (pending.context.source == crate::order_intake::RequestSource::Restock
                || (request == super::TANK_REQUEST
                    && pending.context.source == crate::order_intake::RequestSource::Botanist))
        {
            crate::order_intake::withdraw_unheard(commands, visitor);
        }
    }
}

/// Sends a free worker of `role` to the counter with `order`, to keep what
/// they are handed (`request` names it on the receipt). `None` if nobody can
/// go right now.
///
/// Never a scripted resident: Tech Boyle and Grower Aleksy keep their own
/// threads, and a covert grower carrying the department's fertiliser home is
/// not a request the department made.
#[allow(clippy::too_many_arguments)]
pub(crate) fn send_tech(
    commands: &mut Commands,
    intake: &mut crate::order_intake::Intake,
    residents: &mut crate::crew::AvailableResidents,
    crew: &Query<&CrewMember>,
    role: &str,
    order: Order,
    request: String,
    label: &str,
) -> Option<Entity> {
    let (name, role) = crew
        .iter()
        .filter(|member| member.role == role)
        .filter(|member| super::scripted_residents::scripted_resident(&member.name).is_none())
        .find(|member| intake.available(&member.name))
        .map(|member| (member.name.clone(), member.role.clone()))?;
    let mut retry = Timer::from_seconds(0.0, TimerMode::Once);
    let context = intake.admit(
        if request.starts_with("medical:stock:") {
            crate::order_intake::RequestSource::MedicalStock
        } else if request == super::TANK_REQUEST
            || request == super::security_asks::KIT_REQUEST
            || request.starts_with(super::supply::STOCK_REQUEST_PREFIX)
        {
            crate::order_intake::RequestSource::Restock
        } else {
            crate::order_intake::RequestSource::Engineering
        },
        &name,
        &mut retry,
        false,
    )?;
    let Some(tech) = crate::crew::recall_resident_for_order(commands, residents, &name, &role, 0.0)
    else {
        intake.cancel_admission(&name);
        return None;
    };
    commands.entity(tech).insert((
        crate::order_intake::PendingOrder::new(order, context),
        RetainsDelivery { request },
        Interactable::new(format!("{name} - {label}")),
    ));
    Some(tech)
}

/// Units of `solution` that do `remedy`'s job.
pub(crate) fn units_that_work(solution: &Solution, remedy: Remedy, db: &ChemDb) -> Units {
    solution
        .iter()
        .filter(|(id, _)| remedy.accepts(db.reagents.get(*id)))
        .fold(Units::ZERO, |sum, (_, amount)| sum + amount)
}

/// What the tech calls the equipment, and what they see wrong with it.
fn describe(asset: &str, remedy: Remedy) -> (&'static str, String) {
    let name = match asset.rsplit('.').next().unwrap_or(asset) {
        "generator" => "generator turbine",
        "breaker" => "breaker panel",
        "coolant" => "coolant manifold",
        "power" => "power monitor",
        "air_handler" => "Atmos air handler",
        _ => "equipment",
    };
    let trouble = match remedy {
        Remedy::Suppressant => "burning at the bearings".to_string(),
        Remedy::Heat => "stalled cold, and it won't light".into(),
        Remedy::Charge => "tripped dead, and it won't hold a charge".into(),
        Remedy::Coolant => "running hot, the loop's boiling dry".into(),
        Remedy::Sealant => "split along the mixing line and bleeding into the vents".into(),
        Remedy::Wash(residue) => residue.look().into(),
        Remedy::Treat(need) => format!("hurt: {}", need.label()),
        Remedy::Stock(need) => format!("short of {} medicine", need.label()),
        Remedy::Pesticide => "crawling with pests".into(),
        Remedy::Sterilant => "gone to rot".into(),
        Remedy::Fertiliser => "starving".into(),
        Remedy::Restraint => "nearly empty".into(),
        Remedy::Analysis => "unidentified".into(),
        other => other.need(),
    };
    (name, trouble)
}

#[derive(Resource, Default)]
struct RemedyAsks(Asks);

pub(super) fn register(app: &mut App) {
    app.init_resource::<RemedyAsks>()
        .add_message::<DeliveryReceipt>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            |mut asks: ResMut<RemedyAsks>| *asks = RemedyAsks::default(),
        )
        .add_systems(
            Update,
            (ask_for_remedies, receive_remedies)
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// Sends a tech to the counter for each fault waiting on Chemistry.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_remedies(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut state: ResMut<EngineeringWorkState>,
    mut supplies: Option<ResMut<super::supply::DepartmentSupplies>>,
    donations: Option<Res<super::AidIntakes>>,
    pending: Query<(Entity, &RetainsDelivery), With<crate::order_intake::PendingOrder>>,
    accepted: Query<&RetainsDelivery, With<Order>>,
    asking: Query<(), Or<(With<crate::order_intake::PendingOrder>, With<Order>)>>,
    crew: Query<&CrewMember>,
    mut asks: ResMut<RemedyAsks>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    for asset in &mut state.assets {
        let EngineeringAssetState::AwaitingRemedy {
            incident,
            severity,
            remedy,
            ..
        } = asset.state
        else {
            asks.0.forget(&asset.id);
            continue;
        };
        let department = crate::orders::Department::Engineering;
        let request = format!("{REQUEST}{}", asset.id);
        if super::supply::uses_class_stock(department, remedy)
            && !accepted.iter().any(|order| order.request == request)
        {
            if supplies
                .as_deref_mut()
                .and_then(|stock| stock.use_class(department, remedy))
                == Some(true)
            {
                asset.state = EngineeringAssetState::Faulted { incident, severity };
                asks.0.forget(&asset.id);
                for (visitor, order) in &pending {
                    if order.request == request {
                        crate::order_intake::withdraw_unheard(&mut commands, visitor);
                    }
                }
                continue;
            }
            let coming = donations.as_deref().map_or(Units::ZERO, |intakes| {
                intakes.incoming_for(
                    department,
                    remedy,
                    now - super::aid::COLLECTION_GRACE_SECONDS,
                    &db,
                )
            });
            let at_hand = supplies
                .as_deref()
                .map_or(Units::ZERO, |stock| stock.class_amount(department, remedy));
            if coming.is_positive() && at_hand + coming >= super::supply::work_draw(department) {
                continue;
            }
        }
        if !asks
            .0
            .ready(&asset.id, now, RETRY_SECONDS, |tech| asking.contains(tech))
        {
            continue;
        }
        let (name, trouble) = describe(&asset.id, remedy);
        let reagent = db.reagent(remedy.reference());
        let order = Order {
            reagent,
            specific: false,
            minimum_purity: if severity.get() >= SEVERE {
                SEVERE_PURITY
            } else {
                0.0
            },
            amount: crate::orders::deliverable_amount(&db, reagent, Units::whole(REMEDY_UNITS)),
            plea: format!(
                "The {name}'s {trouble}. Whatever you've got that'll deal with that, I'll carry it straight there."
            ),
            patience: PATIENCE,
            waited: 0.0,
            remedy: Some(remedy),
            preferred_form: None,
        };
        match send_tech(
            &mut commands,
            &mut intake,
            &mut residents,
            &crew,
            "Engineering",
            order,
            request,
            "repair request",
        ) {
            Some(tech) => asks.0.sent(&asset.id, tech, now, RETRY_SECONDS),
            None => asks.0.later(&asset.id, now + 2.0),
        }
    }
}

/// Something that does the job sends Engineering to fix it.
fn receive_remedies(
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut receipts: MessageReader<DeliveryReceipt>,
    mut state: ResMut<EngineeringWorkState>,
    mut asks: ResMut<RemedyAsks>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    let Some(db) = db else {
        receipts.clear();
        return;
    };
    for receipt in receipts.read() {
        let Some(id) = receipt.request.strip_prefix(REQUEST) else {
            continue;
        };
        let Some(asset) = state.asset_mut(id) else {
            continue;
        };
        let EngineeringAssetState::AwaitingRemedy {
            incident,
            severity,
            remedy,
            ..
        } = asset.state
        else {
            continue;
        };
        let (name, _) = describe(id, remedy);
        let line = if units_that_work(&receipt.accepted, remedy, &db) >= Units::whole(REMEDY_UNITS)
        {
            asset.state = EngineeringAssetState::Faulted { incident, severity };
            format!("That'll do it. Getting the {name} back up.")
        } else {
            asks.0.later(id, time.elapsed_secs() + RETRY_SECONDS);
            format!("That won't fix the {name}. I'll be back.")
        };
        if let Some(radio) = radio.as_deref_mut() {
            radio
                .push(RadioEntry::new(RadioChannel::Engineering, line).speaker(&receipt.recipient));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utility_ai::{IncidentId, Normalized};

    fn db() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<EngineeringWorkState>()
            .init_resource::<RemedyAsks>()
            .add_message::<DeliveryReceipt>()
            .add_systems(Update, receive_remedies);
        let breaker = "engineering.asset.breaker";
        app.world_mut()
            .resource_mut::<EngineeringWorkState>()
            .asset_mut(breaker)
            .unwrap()
            .state = EngineeringAssetState::AwaitingRemedy {
            incident: IncidentId(3),
            severity: Normalized::new(0.4).unwrap(),
            remedy: Remedy::Charge,
            since: 0.0,
        };
        app
    }

    fn deliver(app: &mut App, key: &str) {
        let accepted = {
            let db = app.world().resource::<ChemDb>();
            let mut s = Solution::unbounded();
            let _ = s.add(db.reagents.id_of(key).unwrap(), Units::whole(REMEDY_UNITS));
            s
        };
        app.world_mut().write_message(DeliveryReceipt {
            id: 1,
            recipient: "Mechanic Torres".into(),
            supplier: None,
            accepted,
            claimed_label: String::new(),
            request: format!("{REQUEST}engineering.asset.breaker"),
            report: None,
        });
        app.update();
    }

    fn breaker(app: &App) -> EngineeringAssetState {
        app.world()
            .resource::<EngineeringWorkState>()
            .asset("engineering.asset.breaker")
            .unwrap()
            .state
    }

    #[test]
    fn only_something_that_does_the_job_sends_engineering_to_fix_it() {
        let mut app = app();
        deliver(&mut app, "space_cleaner");
        assert!(matches!(
            breaker(&app),
            EngineeringAssetState::AwaitingRemedy { .. }
        ));
        deliver(&mut app, "teslium");
        assert!(matches!(
            breaker(&app),
            EngineeringAssetState::Faulted { .. }
        ));
    }

    #[test]
    fn the_coolant_shelf_covers_a_repair_then_the_empty_shelf_uses_the_window() {
        use crate::orders::Department;
        use crate::utility_ai::DepartmentSupplies;

        let mut app = App::new();
        app.insert_resource(db())
            .init_resource::<Time>()
            .init_resource::<EngineeringWorkState>()
            .init_resource::<DepartmentSupplies>()
            .init_resource::<RemedyAsks>()
            .init_resource::<crate::order_intake::IntakeState>()
            .add_systems(Update, ask_for_remedies);
        app.world_mut().spawn((
            CrewMember { name: "Mechanic Torres".into(), role: "Engineering".into() },
            crate::crew::StationResident,
            crate::crew::Ambient::new(0.0),
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
        ));
        let asset = "engineering.asset.coolant";
        let fault = EngineeringAssetState::AwaitingRemedy {
            incident: IncidentId(3),
            severity: Normalized::new(0.4).unwrap(),
            remedy: Remedy::Coolant,
            since: 0.0,
        };
        for remaining in [10, 0] {
            app.world_mut().resource_mut::<EngineeringWorkState>()
                .asset_mut(asset).unwrap().state = fault;
            app.update();
            assert!(matches!(
                app.world().resource::<EngineeringWorkState>().asset(asset).unwrap().state,
                EngineeringAssetState::Faulted { .. }
            ));
            assert_eq!(
                app.world().resource::<DepartmentSupplies>()
                    .class_amount(Department::Engineering, Remedy::Coolant),
                Units::whole(remaining)
            );
        }
        app.world_mut().resource_mut::<EngineeringWorkState>()
            .asset_mut(asset).unwrap().state = fault;
        app.update();
        app.update();

        let world = app.world_mut();
        let (visit, delivery) = world.query::<(&crate::order_intake::PendingOrder, &RetainsDelivery)>()
            .single(world).expect("one repair visit for the empty shelf");
        assert_eq!(visit.order.remedy, Some(Remedy::Coolant));
        assert_eq!(delivery.request, format!("{REQUEST}{asset}"));
    }

    #[test]
    fn the_tech_describes_the_trouble_and_never_the_fix() {
        for remedy in [
            Remedy::Suppressant,
            Remedy::Heat,
            Remedy::Charge,
            Remedy::Coolant,
            Remedy::Sealant,
        ] {
            let (_, trouble) = describe("engineering.asset.generator", remedy);
            let fix = remedy.reference().replace('_', " ");
            assert!(!trouble.to_lowercase().contains(&fix), "{trouble}");
            assert!(!remedy.need().to_lowercase().contains(&fix));
        }
    }

    #[test]
    fn asks_wait_for_the_tech_then_back_off() {
        let mut asks = Asks::default();
        let tech = Entity::PLACEHOLDER;
        assert!(asks.ready("a", 0.0, 10.0, |_| false));
        asks.sent("a", tech, 0.0, 10.0);
        assert!(
            !asks.ready("a", 50.0, 10.0, |_| true),
            "still at the counter"
        );
        assert!(
            !asks.ready("a", 55.0, 10.0, |_| false),
            "just left: back off"
        );
        assert!(asks.ready("a", 66.0, 10.0, |_| false));
    }
}
