//! The first time the crew catch an antagonist at work, the one who saw it
//! comes to the lab. They post what they picked up in the mailbox, then wait
//! at the window to say what they saw.
//!
//! The radio report still goes out the moment they see it. This is the part
//! the chemist cannot miss: a raised mail flag, a lit call lamp, someone at the
//! glass. It never touches the order cap ([`crate::order_intake::Intake`]),
//! because the visitor asks for nothing. It only shares the window's room.
//!
//! The sample is the hint. Analysing it prints [`SampleFindings`] on the
//! report: what the thing is like, never what to make or where to go.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::Units;
use serde::Deserialize;

use super::discovery::{where_seen, ArcLogLine, Sighted};
use super::{AntagId, Campaign, CampaignId};
use super::discovery::WitnessFollowup;
use crate::analysis_reports::{AnalyzerSnapshot, SampleFindings};
use crate::body::{Bloodstream, Body};
use crate::containers::{Container, ContainerKind};
use crate::crew::{CrewMember, CrewPhase, CrewRoute};
use crate::interaction::Interactable;
use crate::lab::DeliveryLane;
use crate::mailbox::{Mail, Parcel};
use crate::order_intake::{
    queue::QueuePosition, AwaitingConversation, ConversationAccess, OpenOrderConversation,
    OrderConversationOpened, RejectOrder, GREETING_SECONDS,
};
use crate::radio::{channel_for, RadioEntry, RadioLog};

pub(super) fn register(app: &mut App) {
    app.add_message::<Sighted>()
        .add_message::<ArcLogLine>()
        .add_plugins(crate::threat::ScriptPlugin::<SightingScript>::new(
            "data/station.sightings.ron",
            "sightings.ron",
        ))
        .add_systems(
            Update,
            (dispatch, visit, hear, dismiss, log_scans)
                .chain()
                .after(crate::order_intake::accept_orders)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// `assets/data/station.sightings.ron`.
#[derive(Asset, TypePath, Deserialize)]
pub struct SightingScript {
    greetings: Vec<String>,
    thanked: String,
    unheard: String,
    unheard_posted: String,
    evidence: Vec<EvidenceDef>,
}

/// What an antagonist leaves behind for a witness to pick up.
#[derive(Clone, Deserialize)]
struct EvidenceDef {
    antag: AntagId,
    /// Their words for it, added to what they saw.
    posted: String,
    /// The bottle's label; `{where}` is where they saw the thing.
    label: String,
    /// Reagent keys and whole units.
    contents: Vec<(String, i32)>,
    /// What the analysis report says about it.
    findings: String,
}

type Script = crate::threat::Authored<SightingScript>;

/// A witness on their way to the lab, or waiting at its window. Its presence
/// is what `order_intake` counts against the window's room.
#[derive(Component)]
pub struct WitnessVisit {
    antag: AntagId,
    campaign: CampaignId,
    id: u64,
    /// What they tell the chemist at the window.
    account: String,
    /// The sample they carry, until it is posted.
    carrying: Option<Carried>,
    /// They reached the lab (and posted the sample, if they had one).
    posted: bool,
    /// Whether a sample went into the mailbox.
    left_sample: bool,
    /// Seconds since reaching the lab.
    waited: f32,
    greeted: bool,
    heard: bool,
}

struct Carried {
    label: String,
    contents: Vec<(String, i32)>,
    findings: String,
}

/// The window a visitor of `role` is served at, the same rule the hatch and
/// the window panel use.
fn lane_for(role: &str) -> DeliveryLane {
    if role == "Medical" {
        DeliveryLane::Medical
    } else {
        DeliveryLane::Public
    }
}

/// Every sighting goes in the playtest log and marks its arc
/// `CampaignArc::sighted`. An arc's first sends its witness, unless one is
/// already on the way or has been (`CampaignArc::witness_came`, saved with
/// the career).
#[allow(clippy::too_many_arguments)]
fn dispatch(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    mut campaign: Option<ResMut<Campaign>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut sighted: MessageReader<Sighted>,
    mut notes: MessageWriter<ArcLogLine>,
    walking: Query<&WitnessVisit>,
    mut residents: crate::crew::AvailableResidents,
    mut mail: Mail,
) {
    let now = time.elapsed_secs();
    // Sent this frame: their visits are deferred, so `walking` cannot see them.
    let mut sent: Vec<CampaignId> = walking.iter().map(|visit| visit.campaign).collect();
    for sighting in sighted.read() {
        let witness = &sighting.witness;
        let place = where_seen(areas.as_deref(), sighting.at);
        notes.write(ArcLogLine {
            antag: sighting.antag,
            line: format!(
                "SIGHTED t={now:.1}s witness=\"{}\" role={} at=({:.1}, {:.1}) {place} \"{}\"",
                witness.name, witness.role, sighting.at.x, sighting.at.z, sighting.text
            ),
        });
        // Said aloud, so the chemist has heard of it, witness or not.
        if let Some(arc) = campaign
            .as_deref_mut()
            .and_then(|campaign| campaign.active_by_antag_mut(sighting.antag))
            .filter(|arc| arc.outcome.is_none())
        {
            if !arc.sighted {
                arc.sighted = true;
            }
        }
        if sighting.followup == WitnessFollowup::RadioOnly {
            continue;
        }
        let first = campaign
            .as_deref()
            .and_then(|campaign| campaign.active_by_antag(sighting.antag))
            .filter(|arc| arc.outcome.is_none() && !arc.witness_came && !sent.contains(&arc.id))
            .map(|arc| arc.id);
        let (Some(arc), Some(script)) = (first, script.as_deref()) else {
            continue;
        };
        let Some(spot) = mail.posting_spot() else {
            continue;
        };
        // A scripted resident's day is authored; pulling them off it breaks it.
        if crate::utility_ai::scripted_resident(&witness.name).is_some() {
            continue;
        }
        // Busy or hurt: the arc's next sighting gets the chance instead.
        let Some(entity) = crate::crew::recall_resident_for_order(
            &mut commands,
            &mut residents,
            &witness.name,
            &witness.role,
            0.0,
        ) else {
            continue;
        };
        let evidence = script
            .0
            .evidence
            .iter()
            .find(|def| def.antag == sighting.antag)
            .filter(|_| sighting.followup == WitnessFollowup::Sample)
            .filter(|_| mail.reserve(&[None], &[]).is_some());
        let account = match evidence {
            Some(def) => format!("{}\n\n{}", sighting.text, def.posted),
            None => sighting.text.clone(),
        };
        let carrying = evidence.map(|def| Carried {
            label: def.label.replace("{where}", &place),
            contents: def.contents.clone(),
            findings: def.findings.clone(),
        });
        let mut route = CrewRoute::to(spot);
        route.delivery_lane = lane_for(&witness.role);
        let mut visitor = commands.entity(entity);
        if carrying.is_some() {
            visitor.insert(Parcel {
                items: vec![None],
                contents: "something they found".into(),
            });
        }
        visitor.insert((
            WitnessVisit {
                antag: sighting.antag,
                campaign: arc,
                id: rand::random(),
                account,
                carrying,
                posted: false,
                left_sample: false,
                waited: 0.0,
                greeted: false,
                heard: false,
            },
            route,
            Interactable::new(format!("{} — waiting to speak", witness.name)),
        ));
        sent.push(arc);
        notes.write(ArcLogLine {
            antag: sighting.antag,
            line: format!(
                "WITNESS t={now:.1}s {} heads for the lab sample={}",
                witness.name,
                evidence.is_some()
            ),
        });
    }
}

/// Posts the sample on arrival, then waits for a place at the window and for
/// the chemist. Gives up after the same wait an order visitor allows.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn visit(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    mail: Mail,
    mut campaign: Option<ResMut<Campaign>>,
    mut radio: ResMut<RadioLog>,
    mut notes: MessageWriter<ArcLogLine>,
    mut visitors: Query<(
        Entity,
        &CrewMember,
        &mut WitnessVisit,
        &mut CrewRoute,
        Option<&QueuePosition>,
        Option<&mut AwaitingConversation>,
        Option<&Body>,
        Option<&Bloodstream>,
    )>,
) {
    let now = time.elapsed_secs();
    for (entity, member, mut visit, mut route, place, waiting, body, blood) in &mut visitors {
        let unable =
            body.is_some_and(|b| b.0.collapsed) || blood.is_some_and(|b| b.0.incapacitated());
        if unable || route.routing_failed() || route.phase == CrewPhase::Leaving {
            notes.write(ArcLogLine {
                antag: visit.antag,
                line: format!("WITNESS t={now:.1}s {} never made it", member.name),
            });
            send_off(&mut commands, entity, &mut route);
            continue;
        }
        if !visit.posted {
            if route.phase != CrewPhase::Waiting {
                continue;
            }
            visit.posted = true;
            // From here the sample is in the box, which is saved with the
            // world, so a reload must not send a second witness.
            if let Some(arc) = campaign
                .as_deref_mut()
                .and_then(|campaign| campaign.active_by_id_mut(visit.campaign))
            {
                arc.witness_came = true;
            }
            if let (Some(carried), Some(db), Some((mailbox, box_at))) =
                (visit.carrying.take(), db.as_deref(), mail.delivery_target())
            {
                post_sample(&mut commands, db, &carried, visit.antag, mailbox, box_at);
                visit.left_sample = true;
                notes.write(ArcLogLine {
                    antag: visit.antag,
                    line: format!("EVIDENCE t={now:.1}s posted \"{}\"", carried.label),
                });
            }
            // Its room moves from the Parcel to the box in the same flush.
            commands
                .entity(entity)
                .remove::<Parcel>()
                .insert(AwaitingConversation {
                    id: visit.id,
                    arrived: false,
                });
            continue;
        }
        visit.waited += time.delta_secs();
        let arrived = place.is_some_and(|place| place.reached && !place.pickup);
        if let Some(mut waiting) = waiting {
            if waiting.arrived != arrived {
                waiting.arrived = arrived;
            }
        }
        if arrived && !visit.greeted {
            visit.greeted = true;
            if let Some(line) = script.as_deref().and_then(|script| {
                script
                    .0
                    .greetings
                    .get(visit.id as usize % script.0.greetings.len().max(1))
            }) {
                crate::speech::say(
                    &mut commands,
                    entity,
                    line.clone(),
                    crate::speech::SpeechTone::Urgent,
                );
                radio.push(
                    RadioEntry::new(channel_for(&member.role), line.clone())
                        .speaker(&member.name)
                        .urgent(),
                );
            }
        }
        if visit.waited >= GREETING_SECONDS {
            if !visit.heard {
                if let Some(script) = script.as_deref() {
                    let line = if visit.left_sample {
                        &script.0.unheard_posted
                    } else {
                        &script.0.unheard
                    };
                    radio.push(
                        RadioEntry::new(channel_for(&member.role), line.clone())
                            .speaker(&member.name),
                    );
                }
                notes.write(ArcLogLine {
                    antag: visit.antag,
                    line: format!("WITNESS t={now:.1}s {} left unheard", member.name),
                });
            }
            send_off(&mut commands, entity, &mut route);
        }
    }
}

/// A bottle of what they found, in the mailbox, carrying its findings.
fn post_sample(
    commands: &mut Commands,
    db: &crate::chem_data::ChemDb,
    carried: &Carried,
    antag: AntagId,
    mailbox: Entity,
    at: Vec3,
) {
    let mut bottle = Container::new(ContainerKind::Bottle);
    bottle.mutate(db, |solution| {
        for (key, units) in &carried.contents {
            if let Some(id) = db.reagents.id_of(key) {
                let _ = solution.add(id, Units::whole(*units));
            }
        }
    });
    let item = crate::containers::spawn_container(commands, ContainerKind::Bottle, at);
    commands.entity(item).insert((
        bottle,
        crate::labels::Label(carried.label.clone()),
        SampleFindings {
            antag,
            text: carried.findings.clone(),
        },
    ));
    crate::mailbox::put_in(commands, item, mailbox, at);
}

/// Opens the conversation: what they saw, and nothing to accept.
fn hear(
    time: Res<Time>,
    mut requests: MessageReader<FromClient<OpenOrderConversation>>,
    access: ConversationAccess,
    mut visitors: Query<(&CrewMember, &mut WitnessVisit, &AwaitingConversation)>,
    mut replies: MessageWriter<ToClients<OrderConversationOpened>>,
    mut notes: MessageWriter<ArcLogLine>,
) {
    for request in requests.read() {
        if access.player(request.client_id, request.target).is_none() {
            continue;
        }
        let Ok((member, mut visit, waiting)) = visitors.get_mut(request.target) else {
            continue;
        };
        if waiting.id != request.id || !waiting.arrived {
            continue;
        }
        if !visit.heard {
            visit.heard = true;
            notes.write(ArcLogLine {
                antag: visit.antag,
                line: format!(
                    "WITNESS t={:.1}s {} heard after {:.0}s at the lab",
                    time.elapsed_secs(),
                    member.name,
                    visit.waited
                ),
            });
        }
        replies.write(ToClients {
            targets: SendTargets::Single(request.client_id),
            message: OrderConversationOpened {
                target: request.target,
                id: request.id,
                name: member.name.clone(),
                role: member.role.clone(),
                explanation: visit.account.clone(),
                requirements: String::new(),
                patience: 0.0,
                report: true,
            },
        });
    }
}

/// "Thanks": the witness goes back to work.
fn dismiss(
    mut commands: Commands,
    script: Option<Res<Script>>,
    mut requests: MessageReader<FromClient<RejectOrder>>,
    access: ConversationAccess,
    mut visitors: Query<(&WitnessVisit, &AwaitingConversation, &mut CrewRoute)>,
) {
    for request in requests.read() {
        if access.player(request.client_id, request.target).is_none() {
            continue;
        }
        let Ok((visit, waiting, mut route)) = visitors.get_mut(request.target) else {
            continue;
        };
        if waiting.id != request.id || !visit.heard {
            continue;
        }
        if let Some(script) = script.as_deref() {
            crate::speech::say(
                &mut commands,
                request.target,
                script.0.thanked.clone(),
                crate::speech::SpeechTone::Neutral,
            );
        }
        send_off(&mut commands, request.target, &mut route);
    }
}

fn send_off(commands: &mut Commands, entity: Entity, route: &mut CrewRoute) {
    commands
        .entity(entity)
        .remove::<(WitnessVisit, AwaitingConversation, QueuePosition, Parcel)>()
        .insert(Interactable::new("Crew member"));
    route.leave();
}

/// The playtest log's record of a found sample going through the analyzer.
fn log_scans(
    time: Res<Time>,
    scans: Query<&AnalyzerSnapshot, Changed<AnalyzerSnapshot>>,
    samples: Query<&SampleFindings>,
    mut notes: MessageWriter<ArcLogLine>,
) {
    for scan in &scans {
        if let Ok(findings) = samples.get(scan.item) {
            notes.write(ArcLogLine {
                antag: findings.antag,
                line: format!("EVIDENCE t={:.1}s analysed", time.elapsed_secs()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script() -> SightingScript {
        ron::from_str(include_str!("../../assets/data/station.sightings.ron")).unwrap()
    }

    fn db() -> crate::chem_data::ChemDb {
        crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    /// A typo'd reagent key would post an empty bottle.
    #[test]
    fn every_authored_sample_contains_real_chemistry() {
        let script = script();
        let db = db();
        assert!(script.evidence.iter().all(|def| def.antag != AntagId::Spy));
        for def in &script.evidence {
            assert!(def.label.contains("{where}"));
            for (key, units) in &def.contents {
                assert!(
                    db.reagents.id_of(key).is_some(),
                    "{:?}: no reagent '{key}'", def.antag,
                );
                assert!(*units > 0);
            }
        }
        assert!(!script.greetings.is_empty());
    }

    fn witness(posted: bool) -> WitnessVisit {
        WitnessVisit {
            antag: AntagId::Blob,
            campaign: CampaignId(1),
            id: 1,
            account: String::new(),
            carrying: None,
            posted,
            left_sample: false,
            waited: 0.0,
            greeted: false,
            heard: false,
        }
    }

    /// Falsified by a witness that eats into the order cap, or one a new
    /// order visitor can crowd out of the window.
    #[test]
    fn a_witness_takes_room_at_the_window_but_not_a_job() {
        use crate::order_intake::{AcceptedOrder, Intake, IntakeState, RequestSource, OPEN_LIMIT};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<IntakeState>();
        world.insert_resource(crate::orders::Shift {
            station_age_seconds: crate::arc::director::GRACE_MAX_AGE_SECONDS,
            ..default()
        });
        let admits = |world: &mut World| {
            world
                .run_system_once(crate::order_intake::clear_frame_reservations)
                .unwrap();
            world
                .run_system_once(|mut intake: Intake| {
                    intake.admit(
                        RequestSource::Ordinary,
                        "Next",
                        &mut Timer::default(),
                        false,
                    )
                })
                .unwrap()
                .is_some()
        };
        for sequence in 0..OPEN_LIMIT as u64 - 1 {
            world.spawn(AcceptedOrder { sequence });
        }
        world.spawn(witness(true));
        assert!(
            admits(&mut world),
            "one job short of the cap, the witness is not a job"
        );
        world.spawn(witness(true));
        assert!(!admits(&mut world), "two witnesses fill the window's room");
    }

    /// Falsified by an arc that sends someone for every sighting, sends nobody,
    /// or forgets on a reload that its witness already came.
    #[test]
    fn an_arcs_first_sighting_sends_one_witness_whose_sample_reaches_the_box() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::mailbox::MailClaims>()
            .insert_resource(Campaign::new(AntagId::Blob, super::super::Mode::Chemist, 0))
            .insert_resource(crate::threat::Authored(script()))
            .insert_resource(db())
            .init_resource::<RadioLog>()
            .add_message::<Sighted>()
            .add_message::<ArcLogLine>()
            .add_message::<FromClient<OpenOrderConversation>>()
            .add_message::<FromClient<RejectOrder>>()
            .add_message::<ToClients<OrderConversationOpened>>()
            // The whole chain, so a query conflict in any of it panics here
            // rather than on the first launch.
            .add_systems(Update, (dispatch, visit, hear, dismiss, log_scans).chain());
        let mailbox = app
            .world_mut()
            .spawn((
                crate::machines::Machine::new(crate::machines::MachineKind::Mailbox),
                Transform::default(),
            ))
            .id();
        let resident = |app: &mut App, name: &str| {
            app.world_mut()
                .spawn((
                    CrewMember {
                        name: name.into(),
                        role: "Cargo".into(),
                    },
                    Body::default(),
                    Bloodstream::default(),
                    crate::crew::Ambient::new(0.0),
                    crate::crew::StationResident,
                    Transform::default(),
                ))
                .id()
        };
        let first = resident(&mut app, "Porter Lin");
        let second = resident(&mut app, "Porter Abe");
        let sighting = |app: &mut App, name: &str, followup: WitnessFollowup| {
            app.world_mut().write_message(Sighted {
                antag: AntagId::Blob,
                witness: super::super::discovery::Witness {
                    name: name.into(),
                    role: "Cargo".into(),
                },
                at: Vec3::ZERO,
                text: "It's warm.".into(),
                followup,
            });
            app.update();
        };
        let came = |app: &App| app.world().resource::<Campaign>().sole().witness_came;
        let heard_of = |app: &App| app.world().resource::<Campaign>().sole().sighted;

        assert!(!heard_of(&app));
        sighting(&mut app, "Porter Lin", WitnessFollowup::RadioOnly);
        assert!(
            heard_of(&app),
            "known from the first report, before anyone walks"
        );
        assert!(app.world().get::<WitnessVisit>(first).is_none());
        sighting(&mut app, "Porter Lin", WitnessFollowup::Sample);
        let visit = app
            .world()
            .get::<WitnessVisit>(first)
            .expect("the witness heads for the lab");
        assert!(visit.carrying.is_some(), "with a sample for the mailbox");
        assert!(visit.account.contains("mailbox"), "and says where it went");
        assert!(
            app.world().get::<Parcel>(first).is_some(),
            "its room held on the way"
        );

        sighting(&mut app, "Porter Abe", WitnessFollowup::Sample);
        assert!(
            app.world().get::<WitnessVisit>(second).is_none(),
            "one witness per arc, even while the first is still walking"
        );
        assert!(!came(&app), "not until they reach the lab");

        app.world_mut().get_mut::<CrewRoute>(first).unwrap().phase = CrewPhase::Waiting;
        app.update();
        assert!(came(&app), "saved with the arc once the sample is in");
        let posted = app
            .world_mut()
            .query::<(&crate::containers::Stored, &SampleFindings)>()
            .iter(app.world())
            .filter(|(stored, _)| stored.0 == mailbox)
            .count();
        assert_eq!(posted, 1, "the sample is in the box, carrying its findings");

        // Their visit over (or the game reloaded), the arc still sends nobody.
        app.world_mut().entity_mut(first).remove::<WitnessVisit>();
        sighting(&mut app, "Porter Abe", WitnessFollowup::Sample);
        assert!(app.world().get::<WitnessVisit>(second).is_none());
    }

    /// Falsified by findings that never reach the paper.
    #[test]
    fn findings_print_under_the_composition() {
        let mut report = crate::analysis_reports::AnalysisReport::measure(
            &chem_sim::Solution::new(Units::whole(10)),
            &db(),
            1,
            0.0,
            None,
        );
        assert!(!report.read(None).contains("FINDINGS"));
        report.findings = Some("Still warm.".into());
        assert!(report.read(None).ends_with("FINDINGS\nStill warm."));
    }
}
