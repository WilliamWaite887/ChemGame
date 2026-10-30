//! The director's intensity cycle (the Left 4 Dead build-up, peak and relax)
//! and the department stock rate it sets. There is no observer of director
//! state: `update_director` invokes this while deciding, then pushes its rate
//! directly into department supplies.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::HashMap;

use crate::order_intake::{PendingOrder, RequestContext, RequestSource};
use crate::orders::{CrisisOrder, DevelopmentOrder, HostileOrder, IllicitOrder, Order};

const COMFORT_SECONDS: f32 = 90.0;
const RELAX_SECONDS: f32 = 90.0;
const RATE_DOWN_PER_SECOND: f32 = 0.15;
const RATE_UP_PER_SECOND: f32 = 0.025;

/// Where the station is in the director's cycle. Host-only, not saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirectorPhase {
    /// Something urgent is on the counter or an arc holds a pressure lease.
    Peak,
    /// A peak the players resolved without a mistake earns a breather: no new
    /// pressure for [`RELAX_SECONDS`]. A peak that cost stability earns none.
    Relax,
    /// Build-up, with a backlog of routine work.
    Busy,
    /// Nothing on the counter for a while, with the lab open and the
    /// opening over: the station is cruising, so the director pushes.
    Comfort,
    /// Build-up.
    #[default]
    Routine,
}

impl DirectorPhase {
    fn target(self) -> f32 {
        match self {
            Self::Peak => 0.5,
            Self::Relax | Self::Busy => 0.75,
            Self::Comfort => 2.0,
            Self::Routine => 1.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Peak => "peak",
            Self::Relax => "relax",
            Self::Busy => "busy",
            Self::Comfort => "comfort",
            Self::Routine => "routine",
        }
    }
}

/// Session scratch. Only the director owns or reads this resource.
#[derive(Resource, Debug)]
pub(super) struct StockPacing {
    multiplier: f32,
    quiet_for: f32,
    relax_left: f32,
    in_peak: bool,
    /// The current peak cost stability, so it ends without a breather.
    peak_stumbled: bool,
    mode: DirectorPhase,
}

impl Default for StockPacing {
    fn default() -> Self {
        Self {
            multiplier: 1.0,
            quiet_for: 0.0,
            relax_left: 0.0,
            in_peak: false,
            peak_stumbled: false,
            mode: DirectorPhase::Routine,
        }
    }
}

impl StockPacing {
    /// `can_idle`: the lab is open and the director's opening is over, so
    /// an empty counter counts toward Comfort. `stumbled`: stability fell
    /// this frame. That forfeits the current peak's breather and ends a
    /// running one, because a mistake must not buy the player a rest.
    pub(super) fn advance(
        &mut self,
        dt: f32,
        work: Workload,
        urgent_lease: bool,
        chemists: usize,
        can_idle: bool,
        stumbled: bool,
    ) -> f32 {
        // Virtual time gives zero while paused. Do not start a relax or
        // change a rate from a new observation until station time resumes.
        if dt <= 0.0 || !dt.is_finite() {
            return self.multiplier;
        }
        if stumbled {
            self.peak_stumbled |= self.in_peak;
            self.relax_left = 0.0;
        }
        let urgent = work.urgent || urgent_lease;
        if urgent {
            self.quiet_for = 0.0;
            self.in_peak = true;
        } else {
            if std::mem::take(&mut self.in_peak) {
                self.relax_left = if std::mem::take(&mut self.peak_stumbled) {
                    0.0
                } else {
                    RELAX_SECONDS
                };
            }
            self.quiet_for = if work.routine == 0 && can_idle {
                self.quiet_for + dt
            } else {
                0.0
            };
            self.relax_left = (self.relax_left - dt).max(0.0);
        }
        self.mode = if urgent {
            DirectorPhase::Peak
        } else if self.relax_left > 0.0 {
            DirectorPhase::Relax
        } else if work.routine >= chemists.max(1).saturating_mul(2) {
            DirectorPhase::Busy
        } else if self.quiet_for >= COMFORT_SECONDS {
            DirectorPhase::Comfort
        } else {
            DirectorPhase::Routine
        };
        let target = self.mode.target();
        self.multiplier = if target < self.multiplier {
            (self.multiplier - RATE_DOWN_PER_SECOND * dt).max(target)
        } else {
            (self.multiplier + RATE_UP_PER_SECOND * dt).min(target)
        };
        self.multiplier
    }

    pub(super) fn phase(&self) -> DirectorPhase {
        self.mode
    }

    pub(super) fn mode(&self) -> &'static str {
        self.mode.label()
    }

    #[cfg(test)]
    pub(super) fn multiplier(&self) -> f32 {
        self.multiplier
    }
}

pub(super) fn reset(mut pacing: ResMut<StockPacing>, mut leases: ResMut<super::PressureLeases>) {
    *pacing = StockPacing::default();
    // Campaign ids restart in a fresh career. A lease from the previous
    // station must not become an urgent phase for its new arc with that id.
    *leases = super::PressureLeases::default();
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Workload {
    routine: usize,
    urgent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RequestKey {
    Request(u64),
    Legacy(Entity),
}

#[derive(SystemParam)]
pub(super) struct Requests<'w, 's> {
    ai_requests: Query<'w, 's, &'static crate::rogue_ai::AiRequestCard>,
    #[allow(clippy::type_complexity)]
    orders: Query<
        'w,
        's,
        (
            Entity,
            Option<&'static PendingOrder>,
            Option<&'static RequestContext>,
            Has<CrisisOrder>,
        ),
        (
            Or<(With<PendingOrder>, With<Order>)>,
            Without<DevelopmentOrder>,
            Without<IllicitOrder>,
            Without<HostileOrder>,
        ),
    >,
}

impl Requests<'_, '_> {
    pub(super) fn measure(&self) -> Workload {
        let mut requests = HashMap::<RequestKey, bool>::new();
        for (entity, pending, context, crisis) in &self.orders {
            let context = pending.map(|pending| &pending.context).or(context);
            if context.is_some_and(|context| context.source == RequestSource::Personal) {
                continue;
            }
            // Zero is used by legacy fixtures without an assigned intake id.
            let key = context
                .filter(|context| context.id != 0)
                .map_or(RequestKey::Legacy(entity), |context| {
                    RequestKey::Request(context.id)
                });
            let urgent = crisis
                || context.is_some_and(|context| context.source == RequestSource::MedicalCase);
            *requests.entry(key).or_default() |= urgent;
        }
        Workload {
            // JOYEUSE's request occupies its own row rather than an ordinary
            // Order entity. Count that one task without inspecting oddness.
            routine: requests.values().filter(|urgent| !**urgent).count()
                + usize::from(self.ai_requests.iter().any(|card| card.seconds > 0)),
            urgent: requests.values().any(|urgent| *urgent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::director::{install_soak_director, DirectorDecisions, PressureLeases};
    use crate::arc::{AntagId, Campaign, CampaignId, Mode as CampaignMode};
    use crate::instability::{StabilityEvent, StationStability};
    use crate::order_intake::GreetingKind;
    use crate::orders::{Department, OrderKind, OrderResolved, Outcome, Shift};
    use crate::player::Chemist;
    use crate::utility_ai::{supply::run_supplies, DepartmentProblemDirector, DepartmentSupplies};
    use bevy::ecs::system::RunSystemOnce;
    use bevy_replicon::prelude::ClientId;
    use chem_sim::{ReagentId, Units};
    use std::time::Duration;

    #[derive(Resource, Default)]
    struct Charges(usize);

    fn count_shortages(mut events: MessageReader<StabilityEvent>, mut charges: ResMut<Charges>) {
        charges.0 += events
            .read()
            .filter(|event| matches!(event, StabilityEvent::SupplyShortage))
            .count();
    }

    fn app() -> App {
        let mut app = App::new();
        let mut time = Time::<Virtual>::default();
        time.set_max_delta(Duration::from_secs(1000));
        app.add_plugins(bevy::time::TimePlugin)
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::from_secs(1),
            ))
            .insert_resource(time)
            // Open and past the director's opening, so an empty counter can
            // count toward Comfort.
            .insert_resource(Shift {
                accepting_orders: true,
                station_age_seconds: crate::arc::director::GRACE_MAX_AGE_SECONDS,
                ..default()
            })
            .init_resource::<DepartmentSupplies>()
            .init_resource::<DepartmentProblemDirector>()
            .init_resource::<Charges>()
            .add_message::<OrderResolved>()
            .add_message::<StabilityEvent>()
            .add_systems(
                Update,
                (run_supplies.after(DirectorDecisions), count_shortages).chain(),
            );
        install_soak_director(&mut app);
        app.world_mut().spawn(Chemist {
            client: ClientId::Server,
        });
        app.update(); // Establish the real clock's first timestamp (zero delta).
        app
    }

    fn run_for(app: &mut App, seconds: u32) {
        for _ in 0..seconds {
            app.update();
        }
    }

    fn order() -> Order {
        Order {
            reagent: ReagentId(0),
            specific: false,
            minimum_purity: 0.0,
            amount: Units::whole(20),
            plea: "A station request".into(),
            patience: 600.0,
            waited: 0.0,
            remedy: None,
        }
    }

    fn context(id: u64, source: RequestSource) -> RequestContext {
        RequestContext {
            id,
            source,
            campaign: None,
            greeting: GreetingKind::Ordinary,
            step: None,
        }
    }

    fn pending(app: &mut App, id: u64, source: RequestSource) -> Entity {
        app.world_mut()
            .spawn(PendingOrder::new(order(), context(id, source)))
            .id()
    }

    fn rate(app: &App) -> f32 {
        app.world().resource::<StockPacing>().multiplier()
    }

    fn mode(app: &App) -> DirectorPhase {
        app.world().resource::<StockPacing>().mode
    }

    fn assert_rate(app: &App, expected: f32) {
        assert!(
            (rate(app) - expected).abs() < 1e-5,
            "rate {} != {expected}",
            rate(app)
        );
    }

    #[test]
    fn quiet_busy_and_urgent_decisions_reach_the_real_supply_tick_without_a_campaign() {
        let mut quiet = app();
        let mut busy = app();
        let mut urgent = app();
        pending(&mut busy, 1, RequestSource::Ordinary);
        pending(&mut busy, 2, RequestSource::Specific);
        urgent
            .world_mut()
            .resource_mut::<PressureLeases>()
            .set(CampaignId(1), true);
        for app in [&mut quiet, &mut busy, &mut urgent] {
            run_for(app, 170);
            assert_eq!(
                app.world()
                    .resource::<DepartmentSupplies>()
                    .level(Department::Cargo),
                1.0
            );
            run_for(app, 130);
            assert_eq!(
                app.world()
                    .resource::<DepartmentSupplies>()
                    .level(Department::Botany),
                1.0
            );
        }
        for (app, multiplier) in [(&quiet, 2.0), (&busy, 0.75), (&urgent, 0.5)] {
            let level = app
                .world()
                .resource::<DepartmentSupplies>()
                .level(Department::Cargo);
            // No live arc: routine resupply fills the space, within the
            // supply clamp.
            let rate = (multiplier * crate::arc::director::load_drain(0)).clamp(0.5, 2.0);
            // Thirteen ten-second draws from the end of the opening grace.
            assert!(
                (level - (1.0 - 130.0 * rate / 2400.0)).abs() < 1e-5,
                "{multiplier}: {level}"
            );
        }
    }

    #[test]
    fn emergencies_ease_within_ten_seconds_then_allow_ninety_seconds_of_recovery() {
        let mut app = app();
        run_for(&mut app, 150);
        assert_eq!(rate(&app), 2.0);
        let crisis = pending(&mut app, 1, RequestSource::Ordinary);
        app.world_mut().entity_mut(crisis).insert(CrisisOrder);
        run_for(&mut app, 5);
        assert!((rate(&app) - 1.25).abs() < 1e-5);
        run_for(&mut app, 5);
        assert_rate(&app, 0.5);
        app.world_mut().despawn(crisis);
        run_for(&mut app, 10);
        assert_eq!(mode(&app), DirectorPhase::Relax);
        assert_rate(&app, 0.75);
        run_for(&mut app, 79);
        assert_eq!(mode(&app), DirectorPhase::Relax);
        run_for(&mut app, 1);
        assert_eq!(mode(&app), DirectorPhase::Comfort);
        assert!((rate(&app) - 0.775).abs() < 1e-5);
        run_for(&mut app, 48);
        assert!(rate(&app) < 2.0);
        run_for(&mut app, 200);
        assert_eq!(rate(&app), 2.0);
    }

    #[test]
    fn a_peak_that_cost_stability_earns_no_relax_and_a_mistake_ends_one() {
        let mut app = app();
        let crisis = pending(&mut app, 1, RequestSource::Ordinary);
        app.world_mut().entity_mut(crisis).insert(CrisisOrder);
        run_for(&mut app, 10);
        assert_eq!(mode(&app), DirectorPhase::Peak);
        app.world_mut()
            .write_message(StabilityEvent::HostileSucceeded(
                crate::instability::HostileSeverity::Minor,
            ));
        run_for(&mut app, 1);
        app.world_mut().despawn(crisis);
        run_for(&mut app, 1);
        assert_eq!(
            mode(&app),
            DirectorPhase::Routine,
            "no breather after a lost peak"
        );

        let crisis = pending(&mut app, 2, RequestSource::Ordinary);
        app.world_mut().entity_mut(crisis).insert(CrisisOrder);
        run_for(&mut app, 10);
        app.world_mut().despawn(crisis);
        run_for(&mut app, 1);
        assert_eq!(mode(&app), DirectorPhase::Relax, "a clean peak earns one");
        app.world_mut()
            .write_message(StabilityEvent::SupplyShortage);
        run_for(&mut app, 1);
        assert_ne!(mode(&app), DirectorPhase::Relax, "a mistake ends it");
    }

    #[test]
    fn requests_are_deduplicated_and_optional_or_illicit_work_does_not_fill_the_backlog() {
        let mut app = app();
        let ordinary = pending(&mut app, 1, RequestSource::Ordinary);
        // Transitional pending + accepted components and a duplicate id
        // still describe one piece of work.
        app.world_mut()
            .entity_mut(ordinary)
            .insert((order(), context(1, RequestSource::Ordinary)));
        app.world_mut()
            .spawn((order(), context(1, RequestSource::Ordinary)));
        pending(&mut app, 2, RequestSource::Personal);
        app.world_mut()
            .spawn((order(), context(3, RequestSource::Personal)));
        let development = pending(&mut app, 4, RequestSource::Ordinary);
        app.world_mut()
            .entity_mut(development)
            .insert(DevelopmentOrder {
                expiry_standing: -1,
            });
        let illicit = pending(&mut app, 5, RequestSource::Antagonist);
        app.world_mut().entity_mut(illicit).insert(IllicitOrder);
        let hostile = pending(&mut app, 6, RequestSource::Cult);
        app.world_mut().entity_mut(hostile).insert(HostileOrder);
        run_for(&mut app, 120);
        assert_eq!(mode(&app), DirectorPhase::Routine);
        assert_rate(&app, 1.0);
        pending(&mut app, 7, RequestSource::Engineering);
        run_for(&mut app, 5);
        assert_eq!(mode(&app), DirectorPhase::Busy);
        assert_rate(&app, 0.75);
        // Two routine orders are below the two-chemist backlog threshold.
        app.world_mut().spawn(Chemist {
            client: ClientId::Server,
        });
        run_for(&mut app, 10);
        assert_eq!(mode(&app), DirectorPhase::Routine);
        assert_rate(&app, 1.0);
        pending(&mut app, 8, RequestSource::Counter);
        pending(&mut app, 9, RequestSource::Security);
        run_for(&mut app, 5);
        assert_eq!(mode(&app), DirectorPhase::Busy);
    }

    #[test]
    fn a_medical_request_stays_urgent_across_acceptance_and_orphan_crisis_tags_do_not_count() {
        let mut app = app();
        let medic = pending(&mut app, 1, RequestSource::MedicalCase);
        run_for(&mut app, 10);
        assert_eq!(mode(&app), DirectorPhase::Peak);
        app.world_mut()
            .entity_mut(medic)
            .remove::<PendingOrder>()
            .insert((order(), context(1, RequestSource::MedicalCase)));
        run_for(&mut app, 10);
        assert_eq!(mode(&app), DirectorPhase::Peak);
        app.world_mut()
            .entity_mut(medic)
            .remove::<(Order, RequestContext)>()
            .insert(CrisisOrder);
        run_for(&mut app, 1);
        assert_eq!(mode(&app), DirectorPhase::Relax);
    }

    #[test]
    fn an_admission_ceiling_does_not_skip_the_stock_command() {
        let mut app = app();
        app.insert_resource(Campaign::new(AntagId::Spy, CampaignMode::Chemist, 0))
            .init_resource::<StationStability>()
            .insert_resource(crate::lab::CrisisSpots::authored())
            .init_resource::<crate::blob::BlobProgress>()
            .insert_resource(crate::lab::MapReady)
            .insert_resource(super::super::RosterLog {
                started: Some(std::time::Instant::now()),
                ..default()
            });
        app.world_mut()
            .resource_mut::<PressureLeases>()
            .set(CampaignId(1), true);
        run_for(&mut app, 300);
        assert_eq!(app.world().resource::<Campaign>().arcs().count(), 1);
        assert_rate(&app, 0.5);
        assert!(
            (app.world()
                .resource::<DepartmentSupplies>()
                .level(Department::Cargo)
                - (1.0 - 65.0 / 2400.0))
                .abs()
                < 1e-5
        );
    }

    #[test]
    fn paused_station_time_freezes_pacing_and_supplies_and_session_reset_clears_recovery() {
        let mut app = app();
        run_for(&mut app, 300);
        let levels = app.world().resource::<DepartmentSupplies>().snapshot();
        let quiet_for = app.world().resource::<StockPacing>().quiet_for;
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        run_for(&mut app, 60);
        assert_eq!(
            app.world().resource::<DepartmentSupplies>().snapshot(),
            levels
        );
        assert_eq!(app.world().resource::<StockPacing>().quiet_for, quiet_for);
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        pending(&mut app, 1, RequestSource::MedicalCase);
        run_for(&mut app, 10);
        assert_rate(&app, 0.5);
        app.world_mut()
            .resource_mut::<PressureLeases>()
            .set(CampaignId(99), true);
        app.world_mut().run_system_once(reset).unwrap();
        assert!(app.world().resource::<PressureLeases>().held.is_empty());
        let pacing = app.world().resource::<StockPacing>();
        assert_eq!(pacing.multiplier, 1.0);
        assert_eq!(pacing.quiet_for, 0.0);
        assert_eq!(pacing.relax_left, 0.0);
        assert_eq!(pacing.mode, DirectorPhase::Routine);
        // Stock snapshots still consist of levels alone.
        let saved = app.world().resource::<DepartmentSupplies>().snapshot();
        let mut restored = DepartmentSupplies::default();
        restored.restore(&saved);
        assert_eq!(restored.snapshot(), saved);
    }

    #[test]
    fn emergency_relief_does_not_stop_empty_stock_penalties_or_change_delivery_refills() {
        let mut app = app();
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .restore(&HashMap::from([(Department::Cargo, 0.0)]));
        let standing = app.world().resource::<Shift>().standing(Department::Cargo);
        app.world_mut()
            .resource_mut::<PressureLeases>()
            .set(CampaignId(1), true);
        run_for(&mut app, 420);
        assert_eq!(app.world().resource::<Charges>().0, 2);
        assert_eq!(
            app.world().resource::<Shift>().standing(Department::Cargo),
            standing - 2
        );
        app.world_mut().write_message(OrderResolved {
            name: "Cargo crew".into(),
            role: "Cargo".into(),
            reagent: None,
            category: None,
            outcome: Outcome::Success,
            kind: OrderKind::Normal,
            quality: None,
            development: false,
            campaign: None,
            counter_step: None,
        });
        run_for(&mut app, 1);
        let supplies = app.world().resource::<DepartmentSupplies>();
        assert_eq!(supplies.level(Department::Cargo), 0.4);
        assert!(!supplies.asking(Department::Cargo, 0));
    }

    #[test]
    fn joyeuses_separate_request_is_work_without_consuming_a_department_order_slot() {
        let mut app = app();
        let core = app
            .world_mut()
            .spawn(crate::rogue_ai::AiRequestCard {
                reagent: "Kelotane".into(),
                units: 20,
                seconds: 120,
            })
            .id();
        run_for(&mut app, 150);
        assert_eq!(mode(&app), DirectorPhase::Routine);
        assert_rate(&app, 1.0);
        assert_eq!(
            app.world_mut().query::<&Order>().iter(app.world()).count(),
            0
        );
        app.world_mut()
            .entity_mut(core)
            .remove::<crate::rogue_ai::AiRequestCard>();
        run_for(&mut app, 89);
        assert_eq!(mode(&app), DirectorPhase::Routine);
        run_for(&mut app, 1);
        assert_eq!(mode(&app), DirectorPhase::Comfort);
    }
}
