//! The Spy's evidence chain and its public case file (plan section 5, P2).
//!
//! Evidence identifies a technique and a place before it identifies a person:
//!
//! 1. Engineering reports the clamp on the Bridge assay locker (a witness).
//! 2. Cutting the clamp reads its pairing tag, which names the field relay by
//!    Cargo's loading bay. The relay is now a known lead.
//! 3. Seizing the relay reads its kit tag, which names who signed the kit
//!    out. That, or witnessing the operative at illicit work, is what
//!    publicly names them. Nothing else does: an ordinary technician working
//!    nearby is never implicated by proximity, role or suspicion.
//!
//! The board's case line is a projection of discovered facts only
//! ([`SpyLead`], replicated on the locker), never of the private operation.
//!
//! Every report here is triggered by a crew member perceiving something, and
//! says what they perceived, never what the chemist should do about it.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{
    spy_active, support::SupportOfficer, CartridgeCustody, OperativeCustody, Script, SpyDevice,
    SpyOperative, SpyPhase, SpyState, TamperState, TransmitterState,
};
use crate::arc::discovery::{crew_sighting, report, where_seen, SIGHT_METRES};
use crate::arc::Campaign;
use crate::body::Body;
use crate::crew::CrewMember;
use crate::lab::MapReady;
use crate::lab::Solid;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        update_case
            .run_if(crate::net::is_authority)
            .run_if(resource_exists::<MapReady>)
            .run_if(spy_active)
            .run_if(in_state(crate::AppState::Playing))
            .run_if(crate::session::career_session),
    );
}

/// Which pieces of evidence have been read. Saved with the operation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CaseFile {
    pub clamp_read: bool,
    pub relay_read: bool,
    /// The operative's cover name is on the board.
    pub named: bool,
}

/// The one thing the board says about the operation right now: what is wrong,
/// where, and what to do about it. Public by construction.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpyLead {
    None,
    ClampOnLocker,
    ClampCut,
    RelayAtCargo,
    CartridgeSafe,
    OperativeLoose,
    OperativeStranded,
    OperativeSurrendered,
    RelayTransmitting,
}

impl SpyLead {
    /// What the station has observed, in its own words. Hints, never orders.
    pub fn text(self) -> Option<&'static str> {
        Some(match self {
            SpyLead::None => return None,
            SpyLead::ClampOnLocker => {
                "Someone has fitted a clamp to a panel on the Bridge. Nobody signed for the work."
            }
            SpyLead::ClampCut => {
                "The clamp on the Bridge is dead. Whoever fitted it went to a lot of trouble."
            }
            SpyLead::RelayAtCargo => {
                "The dead clamp was paired to something else. Its tag carries a Cargo stores stamp."
            }
            SpyLead::CartridgeSafe => "Whatever was worth the clamp is in Chemistry's keeping now.",
            SpyLead::OperativeLoose => "A person of interest is still walking around the station.",
            SpyLead::OperativeStranded => {
                "The person of interest is hanging around Cargo with nowhere left to go."
            }
            SpyLead::OperativeSurrendered => "The person of interest has stopped resisting.",
            SpyLead::RelayTransmitting => {
                "Something around Cargo is transmitting on a band nobody registered."
            }
        })
    }
}

fn lead(op: &super::SpyOperation) -> SpyLead {
    if op.phase == SpyPhase::Resolved {
        return SpyLead::None;
    }
    if op.transmitter == TransmitterState::Transmitting && op.extraction_warned {
        return SpyLead::RelayTransmitting;
    }
    if op.exposed {
        match op.custody {
            OperativeCustody::Surrendered => return SpyLead::OperativeSurrendered,
            OperativeCustody::Free if op.phase == SpyPhase::Stranded => {
                return SpyLead::OperativeStranded
            }
            OperativeCustody::Free => return SpyLead::OperativeLoose,
            _ => {}
        }
    }
    if op.case.clamp_read && op.transmitter == TransmitterState::Planted {
        return SpyLead::RelayAtCargo;
    }
    if op.cartridge == CartridgeCustody::World {
        return SpyLead::CartridgeSafe;
    }
    match op.tamper {
        TamperState::Installing | TamperState::Armed if op.tamper_reported => {
            SpyLead::ClampOnLocker
        }
        TamperState::Cut => SpyLead::ClampCut,
        _ => SpyLead::None,
    }
}

/// How often the crew get a chance to notice something.
const SIGHTING_SECONDS: f32 = 0.5;
/// A transmitting relay is heard, not seen: through walls, but not far.
const HEARING_METRES: f32 = 14.0;

type Witnesses<'w, 's> = Query<
    'w,
    's,
    (
        &'static CrewMember,
        &'static Transform,
        Option<&'static Body>,
    ),
    (Without<SpyOperative>, Without<SupportOfficer>),
>;

#[allow(clippy::too_many_arguments)]
pub(super) fn update_case(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    devices: Query<(Entity, &SpyDevice, &Transform, Option<&SpyLead>)>,
    crew: Witnesses,
    solids: Query<(&Transform, &Solid)>,
    mut clock: Local<f32>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let script = &script.0;
    let standing = || {
        crew.iter()
            .filter(|(_, _, body)| !body.is_some_and(|body| body.0.collapsed))
            .map(|(member, transform, _)| (member, transform.translation))
    };
    let device_at = |kind: fn(&SpyDevice) -> bool| {
        devices
            .iter()
            .find(|(_, device, ..)| kind(device))
            .map(|(_, _, transform, _)| transform.translation)
    };

    *clock += time.delta_secs();
    if *clock >= SIGHTING_SECONDS && op.phase != SpyPhase::Resolved {
        *clock = 0.0;
        // A clamp being fitted, or already fitted, is seen by whoever passes.
        if !op.tamper_reported && matches!(op.tamper, TamperState::Installing | TamperState::Armed)
        {
            let seen = device_at(|d| matches!(d, SpyDevice::Tamper(_))).and_then(|at| {
                crew_sighting(at, SIGHT_METRES, standing(), &solids).map(|w| (w, at))
            });
            if let Some((witness, at)) = seen {
                op.tamper_reported = true;
                radio.push(report(
                    &witness,
                    script
                        .lines
                        .tamper_report
                        .replace("{where}", &where_seen(areas.as_deref(), at)),
                ));
            }
        }
        // A transmitting relay is heard by whoever is near it.
        if !op.extraction_warned && op.transmitter == TransmitterState::Transmitting {
            let heard = device_at(|d| matches!(d, SpyDevice::Transmitter(_))).and_then(|at| {
                standing()
                    .filter(|(_, from)| from.distance(at) <= HEARING_METRES)
                    .min_by(|a, b| a.1.distance(at).total_cmp(&b.1.distance(at)))
                    .map(|(member, _)| {
                        (
                            crate::arc::discovery::Witness {
                                name: member.name.clone(),
                                role: member.role.clone(),
                            },
                            at,
                        )
                    })
            });
            if let Some((witness, at)) = heard {
                op.extraction_warned = true;
                radio.push(
                    report(
                        &witness,
                        script
                            .lines
                            .extraction_warning
                            .replace("{where}", &where_seen(areas.as_deref(), at)),
                    )
                    .urgent(),
                );
            }
        }
    }

    // The clamp's pairing tag: read the moment it is cut.
    if op.tamper == TamperState::Cut && !op.case.clamp_read {
        op.case.clamp_read = true;
        if matches!(
            op.transmitter,
            TransmitterState::Planted | TransmitterState::Transmitting
        ) {
            radio.push(RadioEntry::new(RadioChannel::Lab, script.lines.clamp_tag.clone()).urgent());
        }
    }
    // The relay's kit tag: read when it is seized, and it names someone.
    if op.transmitter == TransmitterState::Seized
        && op.cartridge != CartridgeCustody::Extracted
        && !op.case.relay_read
    {
        op.case.relay_read = true;
        op.exposed = true;
        radio.push(RadioEntry::new(RadioChannel::Lab, script.lines.relay_tag.clone()).urgent());
    }
    // However they were exposed, the board names them once.
    if op.exposed && !op.case.named {
        op.case.named = true;
        let name = &script.operative.name;
        if let Some(arc) = campaign.active_by_id_mut(op.campaign) {
            if !arc.exposed.contains(name) {
                arc.exposed.push(name.clone());
            }
        }
    }

    let wanted = lead(op);
    for (entity, device, _, current) in &devices {
        if matches!(device, SpyDevice::Locker { .. }) && current != Some(&wanted) {
            commands.entity(entity).insert(wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op() -> super::super::SpyOperation {
        let script: super::super::SpyScript =
            ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
        super::super::SpyOperation::new(crate::arc::CampaignId(1), &script)
    }

    #[test]
    fn an_unreported_clamp_is_not_on_the_board() {
        let mut op = op();
        op.phase = SpyPhase::InstallTamper;
        op.tamper = TamperState::Installing;
        assert_eq!(lead(&op), SpyLead::None);
        op.tamper_reported = true;
        assert_eq!(lead(&op), SpyLead::ClampOnLocker);
    }

    #[test]
    fn a_planted_relay_is_a_lead_only_once_the_clamp_is_read() {
        let mut op = op();
        op.phase = SpyPhase::Restock;
        op.transmitter = TransmitterState::Planted;
        op.tamper = TamperState::Cut;
        assert_eq!(lead(&op), SpyLead::ClampCut);
        op.case.clamp_read = true;
        assert_eq!(lead(&op), SpyLead::RelayAtCargo);
    }

    #[test]
    fn a_transmitting_relay_outranks_everything_and_resolution_clears_it() {
        let mut op = op();
        op.phase = SpyPhase::Extracting;
        op.exposed = true;
        op.transmitter = TransmitterState::Transmitting;
        assert_eq!(
            lead(&op),
            SpyLead::OperativeLoose,
            "nobody has heard it yet"
        );
        op.extraction_warned = true;
        assert_eq!(lead(&op), SpyLead::RelayTransmitting);
        op.phase = SpyPhase::Resolved;
        assert_eq!(lead(&op), SpyLead::None);
    }

    #[test]
    fn every_lead_but_none_is_an_observation_not_an_order() {
        for lead in [
            SpyLead::ClampOnLocker,
            SpyLead::ClampCut,
            SpyLead::RelayAtCargo,
            SpyLead::CartridgeSafe,
            SpyLead::OperativeLoose,
            SpyLead::OperativeStranded,
            SpyLead::OperativeSurrendered,
            SpyLead::RelayTransmitting,
        ] {
            let text = lead.text().expect("text");
            for order in ["Lead:", "cut it", "seize", "secure them", "Stop"] {
                assert!(!text.contains(order), "{text}");
            }
        }
        assert!(SpyLead::None.text().is_none());
    }
}
