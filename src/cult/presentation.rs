//! Public, session-only Chapel state. No membership or attendance crosses the wire.
use crate::arc::{AntagId, Campaign, CampaignId};
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::Units;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RitualPhase {
    Gathering,
    Finale,
}

#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RitualPresentation {
    pub campaign: CampaignId,
    pub phase: RitualPhase,
    pub seconds_left: u16,
    pub treated: Units,
    pub needed: Units,
}

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        sync_presentation
            .after(super::remember_started_finale)
            .after(crate::showdown::resolve_showdown)
            .run_if(crate::net::is_authority)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

pub(crate) fn sync_presentation(
    mut commands: Commands,
    roster: Option<Res<Campaign>>,
    script: Option<Res<super::Script>>,
    spots: Option<Res<crate::lab::CrisisSpots>>,
    rite: Option<Res<super::RiteOpen>>,
    showdown: Option<Res<crate::showdown::Showdown>>,
    mut existing: Query<(Entity, &mut RitualPresentation)>,
) {
    let desired = roster
        .as_ref()
        .and_then(|roster| roster.active_by_antag(AntagId::Cult))
        .filter(|arc| arc.outcome.is_none())
        .and_then(|arc| {
            if let Some(live) = showdown.as_ref().filter(|live| live.campaign == arc.id) {
                let (seconds, treated, needed) = live.status();
                Some(RitualPresentation {
                    campaign: arc.id,
                    phase: RitualPhase::Finale,
                    seconds_left: displayed_seconds(seconds),
                    treated,
                    needed,
                })
            } else {
                rite.as_ref()
                    .filter(|rite| rite.campaign == arc.id)
                    .map(|rite| RitualPresentation {
                        campaign: arc.id,
                        phase: RitualPhase::Gathering,
                        seconds_left: displayed_seconds(rite.remaining),
                        treated: Units::ZERO,
                        needed: Units::ZERO,
                    })
            }
        });
    let mut retained = false;
    for (entity, mut current) in &mut existing {
        if let Some(desired) = desired.as_ref().filter(|_| !retained) {
            if *current != *desired {
                *current = desired.clone();
            }
            retained = true;
        } else {
            commands.entity(entity).despawn();
        }
    }
    if retained {
        return;
    }
    if let (Some(desired), Some(script), Some(spots)) = (desired, script, spots) {
        if let Some(at) = spots.get(&script.altar.spot) {
            commands.spawn((desired, at, Replicated, crate::until_we_leave_the_lab()));
        }
    }
}

fn displayed_seconds(seconds: f32) -> u16 {
    seconds.max(0.0).ceil().min(f32::from(u16::MAX)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cult_public_presentation_tracks_gathering_finale_treatment_and_resolution() {
        let mut app = App::new();
        let script: super::super::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let mut spots = crate::lab::CrisisSpots::default();
        spots.insert(script.altar.spot.clone(), Transform::default());
        app.insert_resource(crate::threat::Authored(script))
            .insert_resource(Campaign::new(AntagId::Cult, crate::arc::Mode::Chemist, 4))
            .insert_resource(spots)
            .insert_resource(super::super::RiteOpen {
                campaign: CampaignId(1),
                remaining: 29.2,
                ..default()
            })
            .add_systems(Update, sync_presentation);
        app.update();
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<RitualPresentation>>()
            .single(app.world())
            .unwrap();
        assert_eq!(
            app.world().get::<RitualPresentation>(entity).unwrap().phase,
            RitualPhase::Gathering
        );
        app.insert_resource(crate::showdown::Showdown::test_ritual(
            CampaignId(1),
            94.3,
            Units::whole(7),
            Units::whole(40),
        ));
        app.update();
        let current = app.world().get::<RitualPresentation>(entity).unwrap();
        assert_eq!(current.seconds_left, 95);
        assert_eq!(current.phase, RitualPhase::Finale);
        assert_eq!(current.treated, Units::whole(7));
        let encoded = ron::to_string(current).unwrap();
        assert!(
            !encoded.contains("attendees")
                && !encoded.contains("devotion")
                && !encoded.contains("pew")
        );
        let late_join: RitualPresentation = ron::from_str(&encoded).unwrap();
        assert_eq!(*current, late_join);
        app.insert_resource(crate::showdown::Showdown::test_ritual(
            CampaignId(1),
            94.1,
            Units::whole(15),
            Units::whole(40),
        ));
        app.update();
        assert_eq!(
            app.world()
                .get::<RitualPresentation>(entity)
                .unwrap()
                .treated,
            Units::whole(15)
        );
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
        app.update();
        assert!(app.world().get_entity(entity).is_err());
    }
}
