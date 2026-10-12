//! Who on the crew noticed something.
//!
//! Antagonist reports go out only when a person actually perceives the thing,
//! never when it spawns or when a phase starts. They then say what that person
//! saw, not what the chemist should do about it.

use bevy::prelude::*;

use crate::lab::Solid;

/// The crew member who noticed, for the radio speaker and channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Witness {
    pub name: String,
    pub role: String,
}

/// How far someone has to be to see a thing, with nothing solid between.
pub const SIGHT_METRES: f32 = 9.0;

/// Same floor, by the band `npc_motion` and `crew::run_errands` use.
const SAME_DECK_BAND: f32 = 1.2 + crate::crew::BODY_OFFSET;

/// The nearest crew member who can see `at` within `range` metres. Closed
/// doors and walls are `Solid`s, so nobody sees through them.
pub fn crew_sighting<'a>(
    at: Vec3,
    range: f32,
    crew: impl IntoIterator<Item = (&'a crate::crew::CrewMember, Vec3)>,
    solids: &Query<(&Transform, &Solid)>,
    smoke: Option<(&crate::air::AirSim, &crate::air::AirTuning)>,
) -> Option<Witness> {
    crew.into_iter()
        .filter(|(_, from)| {
            from.distance(at) <= range
                && (from.y - at.y).abs() < SAME_DECK_BAND
                && !crate::air::smoke_hides(smoke, *from, at)
                && !solids.iter().any(|(transform, solid)| {
                    crate::interaction::authority_segment_blocked(
                        *from,
                        at,
                        transform.translation,
                        solid.half_extents,
                    )
                })
        })
        .min_by(|a, b| a.1.distance(at).total_cmp(&b.1.distance(at)))
        .map(|(member, _)| Witness {
            name: member.name.clone(),
            role: member.role.clone(),
        })
}

/// "in Medical", or somewhere vaguer when the point is not in a named room.
pub fn where_seen(areas: Option<&crate::lab::WalkableAreas>, at: Vec3) -> String {
    areas.and_then(|areas| areas.room_at(at)).map_or_else(
        || "down in the service passages".to_string(),
        |room| format!("in {room}"),
    )
}

/// A report in the witness's own voice, on their department's channel.
pub fn report(witness: &Witness, text: impl Into<String>) -> crate::radio::RadioEntry {
    crate::radio::RadioEntry::new(crate::radio::channel_for(&witness.role), text)
        .speaker(&witness.name)
}
