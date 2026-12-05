//! Saved public incident facts. The host projects what the station can act on
//! from the same state that drives each encounter.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::Units;
use serde::{Deserialize, Serialize};

use super::{AntagId, Campaign, CampaignArc, Reveal, ShowdownForm};
use crate::{blob, changeling, cult, rogue_ai, spy};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Incident {
    pub clue: String,
    pub place: String,
    pub step: Step,
    pub confirmed: bool,
    pub progress: Option<String>,
    pub supplies: Vec<Supply>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Step {
    FindGrowth,
    ClearPatch,
    OpenGrowth,
    StrikeGrowth,
    FollowGrowth,
    FindWard,
    TreatWard,
    StopDefender,
    PrepareRite,
    SealRite,
    InspectClamp,
    SecureLocker,
    SearchFreight,
    RecoverCartridge,
    AnalyzeTraces,
    WorkWithSecurity,
    SearchForVictim,
    ExamineScrap,
    FindCourier,
    ReachHatch,
    BringDownOrganism,
    ChillTissue,
    RuptureTissue,
    SealTissue,
    GainCoreAccess,
    RunPurge,
    CoolCore,
    DropShield,
    ChooseReset,
    Lockdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Supply {
    pub key: String,
    pub amount: Option<Units>,
}

impl Incident {
    fn new(step: Step, clue: impl Into<String>, place: impl Into<String>) -> Self {
        Self {
            clue: clue.into(),
            place: place.into(),
            step,
            confirmed: false,
            progress: None,
            supplies: Vec::new(),
        }
    }

    fn supply(&mut self, key: &str, amount: Option<Units>) {
        self.supplies.push(Supply {
            key: key.into(),
            amount,
        });
    }
}

#[derive(Message, Serialize, Deserialize)]
pub(crate) struct IncidentNotice;

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PublishIncidents;

pub(super) fn register(app: &mut App) {
    app.add_server_message::<IncidentNotice>(Channel::Ordered)
        .add_systems(
            PostUpdate,
            publish
                .in_set(PublishIncidents)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

/// The subset of saved state that actually represents an actionable lead.
/// Used on load as well as during play so resumed cases open quietly.
pub(crate) struct Clues<'a> {
    pub cult_wards: &'a [usize],
    pub cult_rite: bool,
    pub spy: Option<&'a spy::SpyOperation>,
    pub blob: Option<&'a blob::BlobProgress>,
    pub ai: Option<&'a rogue_ai::AiProgress>,
    pub changeling: Option<&'a changeling::Operation>,
    pub changeling_localized: bool,
}

impl Clues<'_> {
    fn known(&self, arc: &CampaignArc) -> bool {
        arc.incident.is_some()
            || match arc.antag {
                AntagId::Cult => {
                    self.cult_rite
                        || arc.objectives.iter().any(|done| *done)
                        || arc.objective_intel.iter().any(|reported| *reported)
                        || self
                            .cult_wards
                            .iter()
                            .any(|i| arc.objectives.get(*i).is_some())
                }
                AntagId::Spy => self.spy.is_some_and(|op| {
                    op.campaign == arc.id
                        && (op.tampering_known() || op.identified() || op.pulled_out)
                }),
                AntagId::Blob => self.blob.is_some_and(|p| {
                    p.campaign == Some(arc.id) && (p.observation.is_some() || p.announced)
                }),
                AntagId::Ai => self
                    .ai
                    .is_some_and(|p| p.campaign == Some(arc.id) && p.discovered),
                AntagId::Changeling => self.changeling.is_some_and(|op| {
                    op.campaign == arc.id
                        && (self.changeling_localized
                            || op.victim_found
                            || op.evidence
                            || op.departure_seen
                            || op.escape_warned
                            || op.revealed)
                }),
            }
    }

    pub(crate) fn restore(&self, roster: &mut Campaign) {
        let seen: Vec<_> = roster
            .arcs()
            .filter(|arc| arc.outcome.is_none() && self.known(arc))
            .map(|arc| (arc.antag, arc.id))
            .collect();
        for (antag, id) in seen {
            roster.remember_incident(antag, id);
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct World<'w, 's> {
    arc_script: Option<Res<'w, super::Script>>,
    spots: Option<Res<'w, crate::lab::CrisisSpots>>,
    rooms: Option<Res<'w, crate::lab::WalkableAreas>>,
    cult: Option<Res<'w, cult::CultProgress>>,
    cult_script: Option<Res<'w, cult::Script>>,
    showdown: Option<Res<'w, crate::showdown::Showdown>>,
    spy: Option<Res<'w, spy::SpyState>>,
    security: Option<Res<'w, crate::security_case::SecurityCaseState>>,
    blob: Option<Res<'w, blob::BlobProgress>>,
    blob_script: Option<Res<'w, blob::Script>>,
    ai: Option<Res<'w, rogue_ai::AiProgress>>,
    ai_script: Option<Res<'w, rogue_ai::Script>>,
    changeling: Option<Res<'w, changeling::ChangelingState>>,
    changeling_script: Option<Res<'w, changeling::Script>>,
    tissue: Query<'w, 's, &'static changeling::ChangelingTissue>,
}

fn publish(
    campaign: Option<ResMut<Campaign>>,
    world: World,
    mut notices: MessageWriter<ToClients<IncidentNotice>>,
) {
    let Some(mut roster) = campaign else { return };
    let updates: Vec<_> = roster
        .arcs()
        .filter_map(|arc| {
            let clues = world.clues(arc);
            if !clues.known(arc) {
                return None;
            }
            let step = arc
                .outcome
                .is_none()
                .then(|| world.project(arc, &clues))
                .flatten();
            let first = roster.first_incident(arc.antag).is_none();
            let different = step
                .as_ref()
                .is_some_and(|step| arc.incident.as_ref() != Some(step));
            (first || different).then_some((arc.id, arc.antag, arc.outcome.is_none(), step))
        })
        .collect();
    for (id, antag, live, step) in updates {
        let first = roster.remember_incident(antag, id);
        if let (Some(arc), Some(step)) = (roster.active_by_id_mut(id), step) {
            arc.incident = Some(step);
        }
        if first && live {
            notices.write(ToClients {
                targets: SendTargets::All,
                message: IncidentNotice,
            });
        }
    }
}

impl World<'_, '_> {
    fn clues(&self, arc: &CampaignArc) -> Clues<'_> {
        let cult = self.cult.as_deref().filter(|p| p.campaign == Some(arc.id));
        let changeling = self
            .changeling
            .as_deref()
            .and_then(|state| state.0.as_ref());
        Clues {
            cult_wards: cult.map_or(&[], |p| p.reported.as_slice()),
            cult_rite: self
                .showdown
                .as_ref()
                .is_some_and(|live| live.campaign == arc.id)
                || cult.is_some_and(|p| p.finale_started),
            spy: self
                .spy
                .as_deref()
                .and_then(|state| state.0.as_ref())
                .filter(|op| op.campaign == arc.id),
            blob: self.blob.as_deref().filter(|p| p.campaign == Some(arc.id)),
            ai: self.ai.as_deref().filter(|p| p.campaign == Some(arc.id)),
            changeling: changeling.filter(|op| op.campaign == arc.id),
            changeling_localized: changeling
                .zip(self.changeling_script.as_deref())
                .is_some_and(|(op, script)| op.localized_report(script)),
        }
    }

    fn project(&self, arc: &CampaignArc, clues: &Clues) -> Option<Incident> {
        match arc.antag {
            AntagId::Blob => Some(growth(clues.blob?, self.blob_script.as_deref()?)),
            AntagId::Cult => self.ritual(arc, clues),
            AntagId::Spy => Some(freight(clues.spy?, self.security.as_deref())),
            AntagId::Changeling => self.organism(clues.changeling?, clues.changeling_localized),
            AntagId::Ai => Some(core(
                clues.ai?,
                self.ai_script.as_deref()?,
                self.arc_script.as_ref().map(|script| &script.0),
            )),
        }
    }

    fn ritual(&self, arc: &CampaignArc, clues: &Clues) -> Option<Incident> {
        let script = self.cult_script.as_deref()?;
        let campaign_script = self.arc_script.as_deref()?;
        let ShowdownForm::Ritual { cure_reagent, .. } =
            &campaign_script.antagonist(arc.antag)?.showdown
        else {
            return None;
        };
        let done = arc.resolved_objectives();
        let mut incident = if let Some(live) = self
            .showdown
            .as_ref()
            .filter(|live| live.campaign == arc.id)
        {
            let (_, delivered, needed) = live.status();
            let mut incident =
                Incident::new(Step::SealRite, "The Chapel rite is active.", "Chapel altar");
            incident.supply(
                cure_reagent,
                Some((needed - delivered).clamp_non_negative()),
            );
            incident
        } else if done >= cult::FINALE_WARDS || clues.cult_rite {
            let mut incident = Incident::new(
                Step::PrepareRite,
                "The interventions have exposed the outer ward.",
                "Chapel altar",
            );
            let extra = done.saturating_sub(cult::FINALE_WARDS);
            incident.supply(
                cure_reagent,
                Some(crate::showdown::seal_needed(campaign_script, extra)),
            );
            incident
        } else {
            let index = arc.objectives.iter().enumerate().position(|(i, done)| {
                !done
                    && (clues.cult_wards.contains(&i) || arc.objective_intel.get(i) == Some(&true))
            });
            index
                .and_then(|index| ward(script, index))
                .unwrap_or_else(|| {
                    Incident::new(
                        Step::FindWard,
                        "The station is collecting reports of strange markings.",
                        "Standing board and department requests",
                    )
                })
        };
        incident.confirmed = arc.reveal == Reveal::Named;
        if !matches!(incident.step, Step::SealRite) {
            incident.progress = Some(format!("Wards broken  {done} / {}", cult::FINALE_WARDS));
        }
        Some(incident)
    }

    fn organism(&self, op: &changeling::Operation, localized: bool) -> Option<Incident> {
        use changeling::{SiteRole, TissueState, VictimState};
        let script = self.changeling_script.as_deref()?;
        let site_room = |site| {
            let at = script.site(self.spots.as_deref()?, site)?;
            self.rooms.as_deref()?.room_at(at)
        };
        let victim = op.victim_name.as_deref().unwrap_or("A crew member");
        let search_area = site_room(SiteRole::Victim).unwrap_or("west maintenance hall");
        let mut incident = if let Some(tissue) = self
            .tissue
            .iter()
            .find(|tissue| tissue.campaign == op.campaign.0)
        {
            let (step, clue) = match tissue.state {
                TissueState::Live => (
                    Step::ChillTissue,
                    "The organism is down. Its exposed tissue is still pulsing.",
                ),
                TissueState::Stiff => (
                    Step::RuptureTissue,
                    "The exposed tissue has gone stiff with cold.",
                ),
                TissueState::Ruptured => (
                    Step::SealTissue,
                    "The tissue has split open. It can be contained.",
                ),
            };
            let mut incident = Incident::new(step, clue, "Exposed tissue at the downed organism");
            if tissue.state == TissueState::Live {
                incident.supply("ice", Some(Units::from_f64(f64::from(script.chill_units))));
            } else if tissue.state == TissueState::Stiff {
                incident.progress = Some(format!(
                    "Tears opened  {} / {}",
                    tissue.rupture, script.rupture_strikes
                ));
            }
            incident
        } else if op.revealed || op.reveal_left.is_some() {
            Incident::new(
                Step::BringDownOrganism,
                "The courier has begun to change shape.",
                if op.escape_warned {
                    "Receiving outer hatch"
                } else {
                    "Follow the exposed courier"
                },
            )
        } else if op.escape_warned || op.departure_seen {
            Incident::new(
                Step::ReachHatch,
                "Receiving has reported movement toward the outer hatch.",
                "Receiving outer hatch",
            )
        } else if op.evidence || op.victim != VictimState::Down {
            Incident::new(Step::FindCourier, "The victim's account or the abnormal tissue gives grounds to confront the courier.", "Service")
        } else if op.victim_found {
            Incident::new(
                Step::ExamineScrap,
                format!("{victim} was found injured. Strange tissue was left at the scene."),
                search_area,
            )
        } else if localized {
            Incident::new(
                Step::SearchForVictim,
                format!("{victim} is missing and a colleague reported a last sighting."),
                search_area,
            )
        } else {
            return None;
        };
        incident.confirmed = op.revealed;
        Some(incident)
    }
}

fn ward(script: &cult::CultScript, index: usize) -> Option<Incident> {
    let treatment = |target: &cult::CultIncidentDef| {
        let mut incident = Incident::new(Step::TreatWard, &target.clue, &target.name);
        incident.supply(&target.treatment, Some(Units::whole(target.amount as i32)));
        incident
    };
    if index == cult::CultScript::altar_ward_index() {
        return Some(treatment(&script.altar));
    }
    for (stage, def) in script.stages.iter().enumerate() {
        if index == script.guard_ward_index(stage) {
            return Some(Incident::new(
                Step::StopDefender,
                &def.guard.clue,
                &def.guard.name,
            ));
        }
        if let Some(anchor) = index
            .checked_sub(script.stage_ward_base(stage))
            .and_then(|i| def.incidents.get(i))
        {
            return Some(treatment(anchor));
        }
    }
    None
}

fn growth(progress: &blob::BlobProgress, script: &blob::BlobScript) -> Incident {
    use blob::{SiteRole, SiteStage};
    let seen = progress.observation.as_ref();
    let site = seen.filter(|seen| seen.inspected).and_then(|seen| {
        let index = script.sites.iter().position(|site| site.id == seen.site)?;
        Some((
            &script.sites[index],
            progress.run.as_ref()?.sites.get(index)?.stage,
        ))
    });
    let (step, clue) = match site {
        Some((_, SiteStage::Spent | SiteStage::Withering { .. })) => {
            (Step::FollowGrowth, "The treated tissue is withering.")
        }
        Some((_, SiteStage::Suppressed { .. })) => (
            Step::StrikeGrowth,
            "The cleaner peeled back the sheath. The tissue underneath is exposed.",
        ),
        Some((_, SiteStage::SuppressedBud { .. })) => (
            Step::FollowGrowth,
            "The bud has pulled back. An established joint is still feeding it.",
        ),
        Some((site, _)) if site.role == SiteRole::Surface => (
            Step::ClearPatch,
            "This thin patch is feeding from a larger growth.",
        ),
        Some(_) => (
            Step::OpenGrowth,
            "A rubbery sheath protects the living tissue underneath.",
        ),
        None => (
            Step::FindGrowth,
            "A crew member reported living growth and saw it recoil from cleaning fluid.",
        ),
    };
    let place = seen.map_or("Reported growth in the station", |seen| seen.place.as_str());
    let mut incident = Incident::new(step, clue, place);
    if matches!(step, Step::FindGrowth | Step::ClearPatch | Step::OpenGrowth) {
        incident.supply(
            &script.treatment,
            Some(Units::from_f64(f64::from(script.treatment_units))),
        );
    }
    incident
}

fn freight(
    op: &spy::SpyOperation,
    security: Option<&crate::security_case::SecurityCaseState>,
) -> Incident {
    use spy::{CartridgeCustody, SpyLead};
    let lead = spy::public_lead(op);
    let trace_ready = security.is_some_and(|cases| {
        cases.traces.iter().any(|trace| {
            trace.campaign == op.campaign && trace.delivered && trace.finding.is_none()
        })
    });
    let (step, place) = match lead {
        SpyLead::CrateLoaded(_) => (Step::SearchFreight, "Cargo outgoing freight"),
        SpyLead::CartridgeStolen => (Step::RecoverCartridge, "Bridge to Cargo"),
        SpyLead::OperativeLoose | SpyLead::OperativeStranded | SpyLead::OperativeSurrendered => (
            Step::WorkWithSecurity,
            "Security or the publicly identified operative",
        ),
        SpyLead::ClampOnLocker => (Step::InspectClamp, "Bridge assay locker"),
        _ if op.cartridge == CartridgeCustody::Locker && op.tampering_known() => {
            (Step::SecureLocker, "Bridge assay locker")
        }
        SpyLead::CrateAtCargo => (Step::SearchFreight, "Cargo outgoing freight"),
        _ if trace_ready => (Step::AnalyzeTraces, "Lab counter, then Security"),
        SpyLead::CartridgeSafe => (Step::WorkWithSecurity, "Security case file"),
        _ => (Step::WorkWithSecurity, "Bridge or Security case file"),
    };
    let clue = lead.text().map_or_else(
        || "Security is investigating tampering at the Bridge assay locker.".into(),
        |line| line.into_owned(),
    );
    Incident::new(step, clue, place)
}

fn core(
    progress: &rogue_ai::AiProgress,
    script: &rogue_ai::AiScript,
    arc: Option<&super::ArcScript>,
) -> Incident {
    use rogue_ai::{Access, AiPhase, Countermeasure};
    let (step, clue) = match (progress.phase, progress.access, progress.purge.counter) {
        (AiPhase::Lockdown, ..) => (
            Step::Lockdown,
            "The unauthorized transfer completed. The station is locked down.",
        ),
        (_, Access::None, _) => (
            Step::GainCoreAccess,
            "The command core is driving unauthorized activity.",
        ),
        (_, _, Countermeasure::Thermal { .. }) => (
            Step::CoolCore,
            "The core stopped the purge at its thermal limit.",
        ),
        (_, _, Countermeasure::Shield) => (
            Step::DropShield,
            "The purge is blocked by an energized coupling.",
        ),
        (_, _, Countermeasure::Choice) => (
            Step::ChooseReset,
            "The purge is ready for its final command.",
        ),
        _ => (Step::RunPurge, "The console is available for manual purge."),
    };
    let mut incident = Incident::new(step, clue, "Bridge command core");
    incident.confirmed = true;
    match step {
        Step::GainCoreAccess => {
            if let Some(order) = arc
                .and_then(|arc| arc.antagonist(AntagId::Ai))
                .and_then(|def| def.counter_steps.first())
            {
                incident.supply(&order.reagent, Some(Units::whole(order.amount as i32)));
            }
            incident.supply(
                &script.purge.force_reagent,
                Some(Units::whole(script.purge.force_units as i32)),
            );
        }
        Step::CoolCore => {
            if let Countermeasure::Thermal { cooled } = progress.purge.counter {
                let remaining = (script.purge.coolant_units as f32 - cooled).max(0.0);
                let raw = (remaining * Units::SCALE as f32).ceil() as i32;
                incident.supply(&script.purge.coolant_reagent, Some(Units::from_raw(raw)));
            }
        }
        Step::DropShield => incident.supply("emp", None),
        Step::ChooseReset => incident.progress = Some(script.choice_line()),
        Step::RunPurge => {
            incident.progress = Some(format!("Stages completed  {} / 3", progress.purge.stage))
        }
        _ => {}
    }
    incident
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::{ArcLifecycle, ArcOutcome, CampaignId, Mode};

    #[test]
    fn a_live_clue_opens_one_guide_and_authority_updates_its_step() {
        let script: blob::BlobScript =
            ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap();
        let core = script.cores()[0];
        let mut app = App::new();
        app.insert_resource(Campaign::new(AntagId::Blob, Mode::Chemist, 0))
            .insert_resource(blob::BlobProgress {
                campaign: Some(CampaignId(1)),
                run: Some(blob::BlobRun::new(&script, core).unwrap()),
                ..default()
            })
            .insert_resource(crate::threat::Authored(script.clone()))
            .add_message::<ToClients<IncidentNotice>>()
            .add_systems(Update, publish);
        let current = |world: &bevy::prelude::World| {
            let roster = world.resource::<Campaign>();
            roster
                .incident_guide(roster.sole())
                .map(|incident| incident.step)
        };
        app.update();
        assert_eq!(current(app.world()), None);

        app.world_mut()
            .resource_mut::<blob::BlobProgress>()
            .observation = Some(blob::GrowthObservation {
            site: script.sites[core].id.clone(),
            place: "Lower Maintenance".into(),
            inspected: false,
        });
        app.update();
        assert_eq!(current(app.world()), Some(Step::FindGrowth));
        assert!(super::super::director::known_to_player(
            app.world().resource::<Campaign>().sole()
        ));
        let notices = app
            .world()
            .resource::<Messages<ToClients<IncidentNotice>>>();
        assert_eq!(notices.len(), 1);

        let mut progress = app.world_mut().resource_mut::<blob::BlobProgress>();
        progress.observation.as_mut().unwrap().inspected = true;
        assert!(progress.run.as_mut().unwrap().suppress(&script, core));
        app.update();
        assert_eq!(current(app.world()), Some(Step::StrikeGrowth));
        let roster = app.world().resource::<Campaign>();
        assert_eq!(roster.first_incident(AntagId::Blob), Some(CampaignId(1)));
        let wire = postcard::to_allocvec(roster).unwrap();
        assert_eq!(postcard::from_bytes::<Campaign>(&wire).unwrap(), *roster);

        let mut roster = app.world_mut().resource_mut::<Campaign>();
        roster.sole_mut().outcome = Some(ArcOutcome::PlotSucceeded);
        roster.retire_resolved();
        let repeat = roster.begin(AntagId::Blob, 0, ArcLifecycle::Module);
        let mut progress = app.world_mut().resource_mut::<blob::BlobProgress>();
        progress.campaign = Some(repeat);
        app.update();
        assert_eq!(current(app.world()), None);
        assert!(
            app.world().resource::<Campaign>().sole().incident.is_some(),
            "the repeat keeps its ordinary lead"
        );
    }

    #[test]
    fn a_run_without_a_clue_does_not_spend_the_first_guide_on_reload() {
        let mut roster = Campaign::new(AntagId::Spy, Mode::Chemist, 0);
        roster.sole_mut().outcome = Some(ArcOutcome::PlotSucceeded);
        roster.retire_resolved();
        let repeat = roster.begin(AntagId::Spy, 0, ArcLifecycle::Module);
        let mut loaded: Campaign = ron::from_str(&ron::to_string(&roster).unwrap()).unwrap();
        assert_eq!(loaded.first_incident(AntagId::Spy), None);
        assert!(loaded.remember_incident(AntagId::Spy, repeat));
        assert_eq!(loaded.first_incident(AntagId::Blob), None);
        let fresh = Campaign::new(AntagId::Spy, Mode::Chemist, 0);
        assert_eq!(fresh.first_incident(AntagId::Spy), None);
    }

    #[test]
    fn legacy_history_counts_as_seen_but_a_vague_sighting_does_not() {
        let old = "(active:[(id:(7),antag:Changeling,plot:0,countered:[],reveal:Hidden,outcome:None,sighted:true,witness_came:true)],completed:[(id:(6),antag:Spy,outcome:PlotSucceeded)],next_id:8)";
        let roster: Campaign = ron::from_str(old).unwrap();
        assert_eq!(roster.first_incident(AntagId::Spy), Some(CampaignId(6)));
        assert_eq!(roster.first_incident(AntagId::Changeling), None);
    }

    #[test]
    fn an_authorized_late_join_gets_the_current_page_without_an_offer() {
        let mut roster = Campaign::new(AntagId::Cult, Mode::Chemist, 0);
        roster.remember_incident(AntagId::Cult, CampaignId(1));
        roster.sole_mut().incident = Some(Incident::new(
            Step::SealRite,
            "The rite is active.",
            "Chapel",
        ));
        let mut app = App::new();
        app.insert_resource(roster)
            .add_message::<ToClients<super::super::CampaignSync>>()
            .add_message::<ToClients<IncidentNotice>>()
            .add_systems(
                Update,
                (super::super::sync_campaign_to_new_clients, publish),
            );
        let client = app.world_mut().spawn(AuthorizedClient).id();
        app.update();
        let mut cursor = bevy::ecs::message::MessageCursor::default();
        let snapshots = app
            .world()
            .resource::<Messages<ToClients<super::super::CampaignSync>>>();
        let snapshot = cursor.read(snapshots).next().unwrap();
        assert!(
            matches!(snapshot.targets, SendTargets::Single(ClientId::Client(id)) if id == client)
        );
        let campaign = &snapshot.message.0;
        assert_eq!(
            campaign.incident_guide(campaign.sole()).unwrap().step,
            Step::SealRite
        );
        assert!(app
            .world()
            .resource::<Messages<ToClients<IncidentNotice>>>()
            .is_empty());
    }
}
