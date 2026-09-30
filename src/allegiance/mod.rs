//! Crew who have quietly changed sides.
//!
//! Generic to every main antagonist: a faction can pull an ordinary resident
//! up a three-rung ladder, and chemistry (or a collapse, at the top rung) can
//! break the hold. What pulls them up, what they do on each rung, and what
//! breaking them yields all belong to the antagonist's own module — this one
//! only keeps the books.
//!
//! Two rules carry the design:
//! - **Who is on which side is a secret.** The ledger is authority-only and is
//!   saved, never replicated. Only the *visible* rungs cross the wire, as
//!   [`Vested`], because a masked acolyte is something every peer can see.
//! - **Identity is the crew name.** Entities churn across reloads; the same
//!   rule `utility_ai::IllicitCustody` and `addiction` follow.

use std::collections::BTreeMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, CampaignId};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::crew::CrewMember;
use crate::net::is_authority;
use crate::AppState;
use chem_sim::{ReagentId, Units};

/// Devotion at or above which a resident is a member at all.
const HIDDEN_AT: f32 = 0.25;
const OPEN_AT: f32 = 0.6;
const BOUND_AT: f32 = 0.9;
/// How far under a threshold a capped nudge is held.
const CAP_MARGIN: f32 = 0.01;

pub struct AllegiancePlugin;

impl Plugin for AllegiancePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AllegianceLedger>()
            .add_message::<HoldBroken>()
            .add_systems(
                Update,
                (
                    follow_live_campaign,
                    break_hold_by_chemistry,
                    sync_vestments,
                )
                    .chain()
                    // A Bound member's collapse is seen by `crew` while they
                    // are still Bound, so it can tell a hostile going down
                    // from a colleague going down.
                    .after(crate::crew::handle_crew_collapse)
                    .run_if(is_authority)
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// How deep someone is. Each faction names these for itself — the Cult's are
/// Sympathizer, Masked and Blooded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Rung {
    /// A member nobody can see. Keeps their ordinary job.
    Hidden,
    /// Visibly changed; has stopped pretending.
    Open,
    /// Past talking down. Only putting them on the floor breaks the hold.
    Bound,
}

impl Rung {
    fn of(devotion: f32) -> Option<Rung> {
        if devotion >= BOUND_AT {
            Some(Rung::Bound)
        } else if devotion >= OPEN_AT {
            Some(Rung::Open)
        } else if devotion >= HIDDEN_AT {
            Some(Rung::Hidden)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Allegiance {
    pub faction: AntagId,
    pub campaign: CampaignId,
    /// 0..=1. Below [`HIDDEN_AT`] this is only leaning, not membership.
    pub devotion: f32,
    /// Permanently freed for this campaign. Also what keeps a station from
    /// being converted wholesale: nobody can be taken twice.
    #[serde(default)]
    pub broken: bool,
    /// Publicly identified — by an investigation, or by someone who was
    /// freed and gave up a name.
    #[serde(default)]
    pub exposed: bool,
    /// The objective slot a Bound member is defending, if posted.
    #[serde(default)]
    pub post: Option<usize>,
}

impl Allegiance {
    pub fn rung(&self) -> Option<Rung> {
        if self.broken {
            None
        } else {
            Rung::of(self.devotion)
        }
    }
}

/// Upper bounds a faction's module passes in with every nudge, so how big a
/// cult may grow is content rather than a constant here.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    /// Members at any rung.
    pub members: usize,
    pub bound: usize,
}

/// Who has turned, keyed by crew name. Saved in `progress.ron`; never
/// replicated.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AllegianceLedger {
    pub members: BTreeMap<String, Allegiance>,
}

impl AllegianceLedger {
    pub fn get(&self, name: &str) -> Option<&Allegiance> {
        self.members.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Allegiance> {
        self.members.get_mut(name)
    }

    /// `name`'s current rung for this faction and campaign, if any.
    pub fn rung(&self, name: &str, faction: AntagId, campaign: CampaignId) -> Option<Rung> {
        self.members
            .get(name)
            .filter(|entry| entry.faction == faction && entry.campaign == campaign)
            .and_then(Allegiance::rung)
    }

    /// Live members of this faction and campaign, with their rung.
    pub fn active(
        &self,
        faction: AntagId,
        campaign: CampaignId,
    ) -> impl Iterator<Item = (&String, &Allegiance, Rung)> {
        self.members.iter().filter_map(move |(name, entry)| {
            (entry.faction == faction && entry.campaign == campaign)
                .then(|| entry.rung().map(|rung| (name, entry, rung)))
                .flatten()
        })
    }

    pub fn count_at_least(&self, faction: AntagId, campaign: CampaignId, rung: Rung) -> usize {
        self.active(faction, campaign)
            .filter(|(_, _, at)| *at >= rung)
            .count()
    }

    /// Moves `name`'s devotion by `delta`, holding it just under a threshold
    /// the caps forbid crossing. A freed resident is never moved. An entry
    /// left over from another faction or campaign is replaced. Returns the
    /// rung before and after, when they differ.
    pub fn nudge(
        &mut self,
        name: &str,
        faction: AntagId,
        campaign: CampaignId,
        delta: f32,
        caps: Caps,
    ) -> Option<(Option<Rung>, Option<Rung>)> {
        let members = self
            .active(faction, campaign)
            .filter(|(other, _, _)| other.as_str() != name)
            .count();
        let bound = self
            .active(faction, campaign)
            .filter(|(other, _, rung)| other.as_str() != name && *rung == Rung::Bound)
            .count();
        let entry = self
            .members
            .entry(name.to_string())
            .or_insert_with(|| Allegiance {
                faction,
                campaign,
                devotion: 0.0,
                broken: false,
                exposed: false,
                post: None,
            });
        if entry.faction != faction || entry.campaign != campaign {
            *entry = Allegiance {
                faction,
                campaign,
                devotion: 0.0,
                broken: false,
                exposed: false,
                post: None,
            };
        }
        if entry.broken {
            return None;
        }
        let before = entry.rung();
        let mut devotion = (entry.devotion + delta).clamp(0.0, 1.0);
        if before.is_none() && members >= caps.members {
            devotion = devotion.min(HIDDEN_AT - CAP_MARGIN);
        }
        if before != Some(Rung::Bound) && bound >= caps.bound {
            devotion = devotion.min(BOUND_AT - CAP_MARGIN);
        }
        entry.devotion = devotion;
        let after = entry.rung();
        (before != after).then_some((before, after))
    }

    /// Frees `name` for good. Returns the rung they were on.
    pub fn break_hold(&mut self, name: &str) -> Option<Rung> {
        let entry = self.members.get_mut(name)?;
        let was = entry.rung();
        entry.devotion = 0.0;
        entry.broken = true;
        entry.post = None;
        was
    }
}

/// The public face of a visible rung. Replicated so every peer dresses the
/// same body; [`Rung::Hidden`] never produces one.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vested {
    pub faction: AntagId,
    pub rung: Rung,
}

/// What breaks a hold by chemistry, inserted by whichever antagonist module
/// owns the live faction. Any member of `treatment`'s category counts, the
/// same leniency every "or anything like it" target grants.
#[derive(Resource, Clone, Copy, Debug)]
pub struct HoldBreaker {
    pub faction: AntagId,
    pub campaign: CampaignId,
    pub treatment: ReagentId,
    /// Absorbed into the blood, not merely swallowed.
    pub amount: Units,
}

/// Someone was freed this frame. The faction's module decides what that
/// yields; this module has already updated the ledger.
#[derive(Message, Clone, Debug)]
pub struct HoldBroken {
    pub name: String,
    pub entity: Entity,
    pub faction: AntagId,
    pub campaign: CampaignId,
    pub was: Rung,
    /// The objective slot they were defending, if posted.
    pub post: Option<usize>,
}

/// Hidden and Open members come back when enough of the treatment reaches
/// their blood; a Bound member only when their body gives out.
pub fn break_hold_by_chemistry(
    db: Option<Res<ChemDb>>,
    breaker: Option<Res<HoldBreaker>>,
    mut ledger: ResMut<AllegianceLedger>,
    crew: Query<(Entity, &CrewMember, &Bloodstream, &Body)>,
    mut broken: MessageWriter<HoldBroken>,
) {
    let (Some(db), Some(breaker)) = (db, breaker) else {
        return;
    };
    for (entity, member, blood, body) in &crew {
        let Some(rung) = ledger.rung(&member.name, breaker.faction, breaker.campaign) else {
            continue;
        };
        let freed = match rung {
            Rung::Bound => body.0.collapsed,
            Rung::Hidden | Rung::Open => {
                crate::orders::category_units(&db, &blood.0.blood, breaker.treatment)
                    >= breaker.amount
            }
        };
        if !freed {
            continue;
        }
        let post = ledger.get(&member.name).and_then(|entry| entry.post);
        ledger.break_hold(&member.name);
        broken.write(HoldBroken {
            name: member.name.clone(),
            entity,
            faction: breaker.faction,
            campaign: breaker.campaign,
            was: rung,
            post,
        });
    }
}

/// Only the live, unresolved campaign has members. A rerolled arc starts with
/// nobody turned, and a finished one — won or lost — lets everyone go: the
/// thing they were serving is over either way.
pub fn follow_live_campaign(
    campaign: Option<Res<crate::arc::Campaign>>,
    mut ledger: ResMut<AllegianceLedger>,
) {
    let Some(campaign) = campaign else {
        return;
    };
    if !campaign.is_changed() {
        return;
    }
    let live = |id| {
        campaign
            .active_by_id(id)
            .is_some_and(|arc| arc.outcome.is_none())
    };
    if ledger.members.values().any(|entry| !live(entry.campaign)) {
        ledger.members.retain(|_, entry| live(entry.campaign));
    }
}

/// Keeps each resident's [`Vested`] matching the ledger.
pub fn sync_vestments(
    mut commands: Commands,
    ledger: Res<AllegianceLedger>,
    crew: Query<(Entity, &CrewMember, Option<&Vested>)>,
) {
    for (entity, member, current) in &crew {
        let wanted = ledger.get(&member.name).and_then(|entry| {
            entry
                .rung()
                .filter(|rung| *rung != Rung::Hidden)
                .map(|rung| Vested {
                    faction: entry.faction,
                    rung,
                })
        });
        match (wanted, current) {
            (Some(wanted), Some(current)) if wanted == *current => {}
            (Some(wanted), _) => {
                commands.entity(entity).insert(wanted);
            }
            (None, Some(_)) => {
                commands.entity(entity).remove::<Vested>();
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CULT: AntagId = AntagId::Cult;
    const ONE: CampaignId = CampaignId(1);
    const ROOMY: Caps = Caps {
        members: 10,
        bound: 10,
    };

    #[test]
    fn devotion_climbs_the_ladder_in_order() {
        let mut ledger = AllegianceLedger::default();
        assert_eq!(ledger.nudge("Ada", CULT, ONE, 0.1, ROOMY), None);
        assert_eq!(
            ledger.nudge("Ada", CULT, ONE, 0.2, ROOMY),
            Some((None, Some(Rung::Hidden)))
        );
        assert_eq!(
            ledger.nudge("Ada", CULT, ONE, 0.3, ROOMY),
            Some((Some(Rung::Hidden), Some(Rung::Open)))
        );
        assert_eq!(
            ledger.nudge("Ada", CULT, ONE, 0.3, ROOMY),
            Some((Some(Rung::Open), Some(Rung::Bound)))
        );
        assert_eq!(ledger.rung("Ada", CULT, ONE), Some(Rung::Bound));
        assert_eq!(ledger.rung("Ada", AntagId::Spy, ONE), None);
    }

    #[test]
    fn caps_hold_new_members_and_bound_members_under_the_line() {
        let caps = Caps {
            members: 1,
            bound: 0,
        };
        let mut ledger = AllegianceLedger::default();
        ledger.nudge("Ada", CULT, ONE, 1.0, caps);
        assert_eq!(
            ledger.rung("Ada", CULT, ONE),
            Some(Rung::Open),
            "no Bound slots"
        );
        ledger.nudge("Bo", CULT, ONE, 1.0, caps);
        assert_eq!(ledger.rung("Bo", CULT, ONE), None, "the cult is full");
        assert!(ledger.get("Bo").unwrap().devotion < HIDDEN_AT);
        assert_eq!(ledger.count_at_least(CULT, ONE, Rung::Hidden), 1);
    }

    #[test]
    fn a_broken_hold_is_permanent_for_the_campaign_only() {
        let mut ledger = AllegianceLedger::default();
        ledger.nudge("Ada", CULT, ONE, 0.7, ROOMY);
        assert_eq!(ledger.break_hold("Ada"), Some(Rung::Open));
        assert_eq!(ledger.nudge("Ada", CULT, ONE, 1.0, ROOMY), None);
        assert_eq!(ledger.rung("Ada", CULT, ONE), None);

        // A later campaign starts clean.
        ledger.nudge("Ada", CULT, CampaignId(2), 0.3, ROOMY);
        assert_eq!(ledger.rung("Ada", CULT, CampaignId(2)), Some(Rung::Hidden));
    }

    #[test]
    fn only_the_live_unresolved_campaign_keeps_members() {
        let mut app = App::new();
        let campaign = crate::arc::Campaign::new(CULT, crate::arc::Mode::Chemist, 0);
        let live = campaign.sole().id;
        let mut ledger = AllegianceLedger::default();
        ledger.nudge("Ada", CULT, live, 0.3, ROOMY);
        ledger.nudge("Bo", CULT, CampaignId(live.0 + 1), 0.3, ROOMY);
        app.insert_resource(campaign)
            .insert_resource(ledger)
            .add_systems(Update, follow_live_campaign);
        app.update();
        let names: Vec<_> = app
            .world()
            .resource::<AllegianceLedger>()
            .members
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            names,
            vec!["Ada".to_string()],
            "a stale campaign's members go"
        );

        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .sole_mut()
            .outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
        app.update();
        assert!(
            app.world()
                .resource::<AllegianceLedger>()
                .members
                .is_empty(),
            "a finished arc lets everyone go"
        );
    }

    #[test]
    fn the_ledger_round_trips_through_ron() {
        let mut ledger = AllegianceLedger::default();
        ledger.nudge("Ada", CULT, ONE, 0.95, ROOMY);
        ledger.get_mut("Ada").unwrap().post = Some(3);
        let text = ron::to_string(&ledger).unwrap();
        assert_eq!(ron::from_str::<AllegianceLedger>(&text).unwrap(), ledger);
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<AllegianceLedger>()
            .insert_resource(ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_message::<HoldBroken>()
            .add_systems(Update, (break_hold_by_chemistry, sync_vestments).chain());
        app
    }

    fn resident(app: &mut App, name: &str) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: name.to_string(),
                    role: "Service".to_string(),
                },
                Bloodstream(chem_sim::Bloodstream::default()),
                Body::default(),
            ))
            .id()
    }

    fn breaker(app: &mut App, reagent: &str) {
        let treatment = app
            .world()
            .resource::<ChemDb>()
            .reagents
            .id_of(reagent)
            .unwrap();
        app.insert_resource(HoldBreaker {
            faction: CULT,
            campaign: ONE,
            treatment,
            amount: Units::whole(4),
        });
    }

    fn dose(app: &mut App, who: Entity, reagent: &str, units: i32) {
        let id = app
            .world()
            .resource::<ChemDb>()
            .reagents
            .id_of(reagent)
            .unwrap();
        let _ = app
            .world_mut()
            .get_mut::<Bloodstream>(who)
            .unwrap()
            .0
            .blood
            .add(id, Units::whole(units));
    }

    #[test]
    fn the_treatment_family_frees_hidden_and_open_members_but_not_bound() {
        let mut app = app();
        breaker(&mut app, "mannitol");
        let ada = resident(&mut app, "Ada");
        let bo = resident(&mut app, "Bo");
        let cy = resident(&mut app, "Cy");
        {
            let mut ledger = app.world_mut().resource_mut::<AllegianceLedger>();
            ledger.nudge("Ada", CULT, ONE, 0.3, ROOMY);
            ledger.nudge("Bo", CULT, ONE, 0.7, ROOMY);
            ledger.nudge("Cy", CULT, ONE, 0.95, ROOMY);
        }
        dose(&mut app, ada, "dylovene", 20);
        dose(&mut app, bo, "synaptizine", 3);
        app.update();
        assert!(
            app.world()
                .resource::<AllegianceLedger>()
                .rung("Ada", CULT, ONE)
                .is_some(),
            "the wrong family does nothing"
        );
        assert!(
            app.world()
                .resource::<AllegianceLedger>()
                .rung("Bo", CULT, ONE)
                .is_some(),
            "under the threshold does nothing"
        );

        dose(&mut app, ada, "mannitol", 4);
        dose(&mut app, bo, "synaptizine", 1);
        dose(&mut app, cy, "mannitol", 20);
        app.update();
        let ledger = app.world().resource::<AllegianceLedger>();
        assert_eq!(ledger.rung("Ada", CULT, ONE), None);
        assert_eq!(
            ledger.rung("Bo", CULT, ONE),
            None,
            "any member of the family counts"
        );
        assert_eq!(
            ledger.rung("Cy", CULT, ONE),
            Some(Rung::Bound),
            "a Bound member cannot be talked down"
        );
        let freed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<HoldBroken>>()
            .drain()
            .map(|message| (message.name, message.was))
            .collect();
        assert_eq!(
            freed,
            vec![
                ("Ada".to_string(), Rung::Hidden),
                ("Bo".to_string(), Rung::Open)
            ]
        );

        app.world_mut().get_mut::<Body>(cy).unwrap().0.collapsed = true;
        app.update();
        assert_eq!(
            app.world()
                .resource::<AllegianceLedger>()
                .rung("Cy", CULT, ONE),
            None
        );
    }

    #[test]
    fn only_visible_rungs_are_vested() {
        let mut app = app();
        let ada = resident(&mut app, "Ada");
        let bo = resident(&mut app, "Bo");
        {
            let mut ledger = app.world_mut().resource_mut::<AllegianceLedger>();
            ledger.nudge("Ada", CULT, ONE, 0.3, ROOMY);
            ledger.nudge("Bo", CULT, ONE, 0.7, ROOMY);
        }
        app.update();
        assert!(
            app.world().get::<Vested>(ada).is_none(),
            "a Hidden member must look like anyone else"
        );
        assert_eq!(
            app.world().get::<Vested>(bo),
            Some(&Vested {
                faction: CULT,
                rung: Rung::Open
            })
        );
        app.world_mut()
            .resource_mut::<AllegianceLedger>()
            .break_hold("Bo");
        app.update();
        assert!(app.world().get::<Vested>(bo).is_none());
    }
}
