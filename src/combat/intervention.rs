//! Whether force against a replacement antagonist's actor is justified.
//!
//! One narrow policy that melee (`melee::handle_melee`) and harmful chemistry
//! (`chem_world::respond_to_unwanted_exposure`) both read, so a blow and a
//! dose agree about who is fair game. Absent means an ordinary person:
//! innocent, merely suspected, or a covert actor nobody has exposed yet — a
//! hidden antagonist component or a held weapon is not proof.
//!
//! The Cult keeps its own marker-based exemptions untouched; only the new
//! arcs from `docs/antagonist-expansion-plan.md` insert this.

use bevy::prelude::*;

/// Public grounds for intervening, set by the arc that owns the actor from
/// observed events.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterventionGrounds {
    /// Publicly exposed and running: may be intercepted without `Pursuit`.
    ExposedFleeing,
    /// Attacking someone right now: self-defence.
    ActivelyHostile,
    /// Gave up. Protected again.
    Surrendered,
    /// In custody. Protected again.
    Secured,
}

impl InterventionGrounds {
    /// Whether melee or a harmful dose against this actor is justified.
    pub fn permits_force(self) -> bool {
        matches!(self, Self::ExposedFleeing | Self::ActivelyHostile)
    }
}

/// `None` is an ordinary person, never fair game.
pub fn force_permitted(grounds: Option<&InterventionGrounds>) -> bool {
    grounds.is_some_and(|grounds| grounds.permits_force())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exposed_flight_or_active_hostility_permit_force() {
        assert!(!force_permitted(None), "suspicion alone is not grounds");
        assert!(force_permitted(Some(&InterventionGrounds::ExposedFleeing)));
        assert!(force_permitted(Some(&InterventionGrounds::ActivelyHostile)));
        assert!(!force_permitted(Some(&InterventionGrounds::Surrendered)));
        assert!(!force_permitted(Some(&InterventionGrounds::Secured)));
    }
}
