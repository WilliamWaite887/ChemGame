//! Cult disturbances are announced only when a crew member actually sees one.
//!
//! A new anchor or a posted guard used to go out on the radio the moment it
//! spawned. Now whoever first sees it says what they saw, in their own words,
//! on their own channel. The clue text is already an observation; its
//! location code ("MAINT:") is dropped, since the witness is standing there.
//! Anyone the Cult has a hold on keeps quiet.

use bevy::prelude::*;

use super::{CultProgress, Cultist, RitualAnchor, Script};
use crate::arc::discovery::{crew_sighting, WitnessFollowup, SIGHT_METRES};
use crate::body::Body;
use crate::crew::CrewMember;
use crate::lab::{MapReady, Solid};
use crate::radio::RadioLog;

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        report_cult_sightings
            .run_if(crate::net::is_authority)
            .run_if(crate::arc::is_active(crate::arc::AntagId::Cult))
            .run_if(resource_exists::<MapReady>)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

const SIGHTING_SECONDS: f32 = 0.5;

/// The observation itself, without its location code.
fn spoken(clue: &str) -> &str {
    clue.split_once(": ").map_or(clue, |(_, said)| said)
}

type Witnesses<'w, 's> = Query<
    'w,
    's,
    (
        &'static CrewMember,
        &'static Transform,
        Option<&'static Body>,
    ),
    Without<Cultist>,
>;

#[allow(clippy::too_many_arguments)]
pub(super) fn report_cult_sightings(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Res<crate::arc::Campaign>,
    ledger: Res<crate::allegiance::AllegianceLedger>,
    mut progress: ResMut<CultProgress>,
    mut radio: ResMut<RadioLog>,
    anchors: Query<(&RitualAnchor, &Transform)>,
    guards: Query<(&Cultist, &Transform)>,
    crew: Witnesses,
    solids: Query<(&Transform, &Solid)>,
    mut clock: Local<f32>,
    smoke: crate::air::SmokeSight,
    mut sightings: crate::arc::discovery::Sightings,
) {
    *clock += time.delta_secs();
    if *clock < SIGHTING_SECONDS {
        return;
    }
    *clock = 0.0;
    let Some(script) = script else { return };
    let Some(campaign) = campaign.active_by_antag(crate::arc::AntagId::Cult) else {
        return;
    };
    let witnesses = || {
        crew.iter()
            .filter(|(member, _, body)| {
                !body.is_some_and(|body| body.0.collapsed)
                    && ledger
                        .rung(&member.name, crate::arc::AntagId::Cult, campaign.id)
                        .is_none()
            })
            .map(|(member, transform, _)| (member, transform.translation))
    };

    let mut seen: Vec<usize> = Vec::new();
    for (anchor, transform) in &anchors {
        if progress.reported.contains(&anchor.index) {
            continue;
        }
        if let Some(witness) = crew_sighting(
            transform.translation,
            SIGHT_METRES,
            witnesses(),
            &solids,
            smoke.get(),
        ) {
            let at = transform.translation;
            radio.push(
                sightings
                    .report(
                        crate::arc::AntagId::Cult,
                        &witness,
                        at,
                        spoken(&anchor.clue),
                        WitnessFollowup::Sample,
                    )
                    .negative(),
            );
            seen.push(anchor.index);
        }
    }
    for (cultist, transform) in &guards {
        let Some(index) = cultist.wards_incident else {
            continue;
        };
        if progress.reported.contains(&index) {
            continue;
        }
        let Some(stage) =
            (0..script.0.stages.len()).find(|&stage| script.0.guard_ward_index(stage) == index)
        else {
            continue;
        };
        if let Some(witness) = crew_sighting(
            transform.translation,
            SIGHT_METRES,
            witnesses(),
            &solids,
            smoke.get(),
        ) {
            let clue = spoken(&script.0.stages[stage].guard.clue);
            let at = transform.translation;
            radio.push(
                sightings
                    .report(crate::arc::AntagId::Cult, &witness, at, clue, WitnessFollowup::RadioOnly)
                    .negative(),
            );
            seen.push(index);
        }
    }
    for index in seen {
        if !progress.reported.contains(&index) {
            progress.reported.push(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chem_sim::Units;
    use std::time::Duration;

    fn app() -> App {
        let script: super::super::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let mut app = App::new();
        app.insert_resource(crate::threat::Authored(script))
            .insert_resource(crate::arc::Campaign::new(
                crate::arc::AntagId::Cult,
                crate::arc::Mode::Chemist,
                4,
            ))
            .init_resource::<crate::allegiance::AllegianceLedger>()
            .init_resource::<CultProgress>()
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .add_systems(Update, report_cult_sightings);
        app.world_mut().spawn((
            RitualAnchor {
                index: 0,
                name: "Wet chalk sigil".into(),
                clue: "MAINT: A dark chalk mark has appeared.".into(),
                treatment: "space_cleaner".into(),
                amount: Units::whole(5),
            },
            Transform::from_xyz(0.0, 0.5, 0.0),
        ));
        app
    }

    fn step(app: &mut App, seconds: f32) {
        for _ in 0..(seconds / 0.25) as usize {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(0.25));
            app.update();
        }
    }

    #[test]
    fn a_disturbance_nobody_has_seen_is_never_announced() {
        let mut app = app();
        step(&mut app, 3.0);
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
        assert!(app.world().resource::<CultProgress>().reported.is_empty());
    }

    #[test]
    fn the_first_witness_reports_it_once_in_their_own_words() {
        let mut app = app();
        app.world_mut().spawn((
            CrewMember {
                name: "Botanist Ivy".into(),
                role: "Service".into(),
            },
            Transform::from_xyz(3.0, crate::crew::BODY_OFFSET, 0.0),
        ));
        step(&mut app, 3.0);
        let entries = &app.world().resource::<RadioLog>().entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].speaker.as_deref(), Some("Botanist Ivy"));
        assert_eq!(entries[0].text, "A dark chalk mark has appeared.");
        assert_eq!(app.world().resource::<CultProgress>().reported, vec![0]);
    }
}
