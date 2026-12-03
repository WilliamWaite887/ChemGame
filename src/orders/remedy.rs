//! What a broken thing on the station needs from Chemistry.
//!
//! A remedy is never a named reagent. It is a job the chemistry has to be able
//! to do: put out a fire, light a stalled turbine, carry a charge, chill a
//! loop, seal a split, wash a filter. Whatever does that job counts, and the
//! world effects in `chem.reagents.ron` are what decide it. The person asking
//! describes what they see, never the fix.

use chem_sim::{Category, DamageKind, Reagent, ReagentEffect, StatusKind, WorldEffect};
use serde::{Deserialize, Serialize};

use crate::air::Residue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Remedy {
    /// A scrubber filter caked with this.
    Wash(Residue),
    /// Something is burning.
    Suppressant,
    /// Something has stalled cold and will not light.
    Heat,
    /// Something will not hold a charge.
    Charge,
    /// Something is running hot.
    Coolant,
    /// Something has split open.
    Sealant,
    /// A patient, and what their body actually needs. Appended last: orders
    /// are postcard-saved.
    Treat(Need),
    /// A bed crawling with pests: anything that poisons them. Botany's three
    /// are appended after `Treat` for the same reason.
    Pesticide,
    /// A bed gone to rot and mould: the organic filter wash, sterilizine.
    Sterilant,
    /// Botany's nutrient tank has run dry: a fertiliser.
    Fertiliser,
    /// Security's restraint kit has run low: anything that puts a suspect
    /// down without putting them in Medical. Appended after Botany's.
    Restraint,
    /// Something Security found, to be identified: the bottle handed back with
    /// its printed analysis clipped on. No reagent does this job; the counter
    /// judges the bundle (`orders::analysis_handover`).
    Analysis,
    /// Bulk medicine for Medical's shelf, measured into doses by staff.
    Stock(Need),
    EvidenceCleaner,
    PackingFoam,
    EquipmentLubricant,
    FloorCleaner,
    Refrigerant,
    ContactCleaner,
}

/// What a casualty's body needs treated, read off the body itself (see
/// `crew::utility_casualty_kind`). A medicine counts when one of its effects
/// does that work, so a bleeding patient takes anything that heals brute and
/// a concussed one only what clears the concussion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Need {
    Bleeding,
    Burns,
    Poisoning,
    Breathing,
    Concussion,
    /// Hay fever, from Botany's pollen. Appended: orders are postcard-saved.
    Allergy,
}

impl Need {
    /// Whether this reagent's own effects treat it. Conditional heals (only
    /// on someone burning, only on someone critical) never count: an
    /// accident cannot promise the condition.
    pub fn met_by(self, reagent: &Reagent) -> bool {
        let heals = |wanted: DamageKind| {
            reagent.effects.iter().any(|effect| match *effect {
                ReagentEffect::Heal(kind, amount) | ReagentEffect::TopicalHeal(kind, amount) => {
                    kind == wanted && amount.is_positive()
                }
                _ => false,
            })
        };
        match self {
            Need::Bleeding => heals(DamageKind::Brute),
            Need::Burns => heals(DamageKind::Burn),
            Need::Breathing => heals(DamageKind::Oxygen),
            Need::Poisoning => heals(DamageKind::Toxin)
                || reagent.effects.iter().any(
                    |effect| matches!(effect, ReagentEffect::Purge(amount) if amount.is_positive()),
                ),
            Need::Concussion => counters(reagent, StatusKind::Concussed),
            Need::Allergy => counters(reagent, StatusKind::Allergic),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Need::Bleeding => "bleeding",
            Need::Burns => "burns",
            Need::Poisoning => "poisoning",
            Need::Breathing => "breathing trouble",
            Need::Concussion => "a concussion",
            Need::Allergy => "hay fever",
        }
    }
}

/// Whether one of this reagent's own effects clears `status`.
fn counters(reagent: &Reagent, status: StatusKind) -> bool {
    reagent
        .effects
        .iter()
        .any(|effect| matches!(effect, ReagentEffect::Counter { kind, .. } if *kind == status))
}

impl Remedy {
    /// Whether this reagent does the job. Medicine and contraband never do:
    /// nobody fixes a breaker with burn salve.
    pub fn accepts(self, reagent: &Reagent) -> bool {
        // A patient is the one job only medicine does.
        if let Remedy::Treat(need) | Remedy::Stock(need) = self {
            return reagent
                .categories
                .iter()
                .any(|category| category.is_legitimately_orderable())
                && need.met_by(reagent);
        }
        if reagent
            .categories
            .iter()
            .any(|category| category.is_legitimately_orderable() || *category == Category::Illicit)
        {
            return false;
        }
        let has = |wanted: fn(&WorldEffect) -> bool| reagent.world_effects.iter().any(wanted);
        match self {
            Remedy::Wash(residue) => residue.washed_by(reagent),
            // Puts a fire out, or smothers it under cold foam.
            Remedy::Suppressant => {
                has(|e| matches!(e, WorldEffect::Extinguish { .. }))
                    || has(|e| matches!(e, WorldEffect::Chill { .. }))
                        && has(|e| matches!(e, WorldEffect::ExpandFoam { .. }))
            }
            Remedy::Heat => has(|e| matches!(e, WorldEffect::Ignite { .. })),
            Remedy::Charge => has(|e| matches!(e, WorldEffect::Electrify { .. })),
            Remedy::Coolant => has(|e| matches!(e, WorldEffect::Chill { .. })),
            Remedy::Sealant => has(|e| matches!(e, WorldEffect::ExpandFoam { solid: true, .. })),
            // Whatever poisons a body poisons a beetle: a toxin, or anything
            // filed as a poison, whose harm may come late (amanitin).
            Remedy::Pesticide => {
                reagent.categories.contains(&Category::Poisons)
                    || reagent.effects.iter().any(|effect| {
                        matches!(effect, ReagentEffect::Harm(DamageKind::Toxin, amount) if amount.is_positive())
                    })
            }
            Remedy::Sterilant => Residue::Organic.washed_by(reagent),
            Remedy::Fertiliser => has(|e| matches!(e, WorldEffect::Nourish { .. })),
            // Calms, sedates, staggers or blinds whoever is standing in it.
            Remedy::Restraint => {
                has(|e| {
                    matches!(
                        e,
                        WorldEffect::Aura {
                            status: StatusKind::Pacified | StatusKind::Sedated | StatusKind::Unsteady,
                            ..
                        }
                    )
                }) || has(|e| matches!(e, WorldEffect::Flash { .. }))
            }
            Remedy::EvidenceCleaner => matches!(reagent.key.as_str(), "space_cleaner" | "sterilizine"),
            Remedy::PackingFoam => matches!(reagent.key.as_str(), "chemical_foam" | "metal_foam"),
            Remedy::EquipmentLubricant => matches!(reagent.key.as_str(), "glycerol" | "space_lube"),
            Remedy::FloorCleaner => matches!(reagent.key.as_str(), "space_cleaner" | "absorbent_powder" | "sterilizine"),
            Remedy::Refrigerant => matches!(reagent.key.as_str(), "ice" | "cryostylane"),
            Remedy::ContactCleaner => matches!(reagent.key.as_str(), "drying_agent" | "space_cleaner"),
            Remedy::Analysis => false,
            Remedy::Treat(_) | Remedy::Stock(_) => unreachable!("handled above"),
        }
    }

    /// What it needs, as the order queue shows it: the trouble, not the cure.
    pub fn need(self) -> String {
        match self {
            Remedy::Wash(residue) => format!("to wash a scrubber filter: {}", residue.wants()),
            Remedy::Suppressant => "for a machine that is on fire".into(),
            Remedy::Heat => "to light a machine that has stalled cold".into(),
            Remedy::Charge => "for a breaker that will not hold a charge".into(),
            Remedy::Coolant => "for a cooling loop that is boiling dry".into(),
            Remedy::Sealant => "to close a split line".into(),
            Remedy::Treat(need) => format!("to treat {}", need.label()),
            Remedy::Stock(need) => format!(
                "{} medicine for Medical's shelf",
                match need {
                    Need::Burns => "burn",
                    Need::Bleeding => "trauma",
                    Need::Poisoning => "poison",
                    Need::Breathing => "breathing",
                    Need::Concussion => "concussion",
                    Need::Allergy => "allergy",
                }
            ),
            Remedy::Pesticide => "for a bed crawling with pests".into(),
            Remedy::Sterilant => "for a bed gone to rot".into(),
            Remedy::Fertiliser => "for an empty nutrient tank".into(),
            Remedy::Restraint => "for Security's restraint kit".into(),
            Remedy::Analysis => "a found sample analysed: the bottle back with its report".into(),
            Remedy::EvidenceCleaner => "to clean the evidence bench".into(),
            Remedy::PackingFoam => "to cushion cargo for dispatch".into(),
            Remedy::EquipmentLubricant => "to lubricate Cargo's sorting equipment".into(),
            Remedy::FloorCleaner => "for Service to clean up spills".into(),
            Remedy::Refrigerant => "to cool equipment".into(),
            Remedy::ContactCleaner => "to clean the communications equipment".into(),
        }
    }

    /// Whether a mixture at this pH can do the job. Only a crusted filter
    /// cares: see [`Residue::ph_ok`].
    pub fn ph_ok(self, ph: f32) -> bool {
        match self {
            Remedy::Wash(residue) => residue.ph_ok(ph),
            _ => true,
        }
    }

    /// The reagent a request is written around. Only reports ever name it,
    /// and only once something was delivered.
    pub fn reference(self) -> &'static str {
        match self {
            Remedy::Wash(residue) => residue.reference(),
            Remedy::Suppressant => "carbon_dioxide",
            Remedy::Heat => "pyrosium",
            Remedy::Charge => "teslium",
            Remedy::Coolant => "cryostylane",
            Remedy::Sealant => "metal_foam",
            Remedy::Stock(need) => Remedy::Treat(need).reference(),
            Remedy::Treat(Need::Bleeding) => "bicaridine",
            Remedy::Treat(Need::Burns) => "kelotane",
            Remedy::Treat(Need::Poisoning) => "dylovene",
            Remedy::Treat(Need::Breathing) => "dexalin",
            Remedy::Treat(Need::Concussion) => "mannitol",
            Remedy::Treat(Need::Allergy) => "diphenhydramine",
            Remedy::Pesticide => "sulfur",
            Remedy::Sterilant => "sterilizine",
            Remedy::Fertiliser => "ammonia",
            Remedy::Restraint => "pax",
            Remedy::EvidenceCleaner | Remedy::FloorCleaner => "space_cleaner",
            Remedy::PackingFoam => "chemical_foam",
            Remedy::EquipmentLubricant => "space_lube",
            Remedy::Refrigerant => "ice",
            Remedy::ContactCleaner => "drying_agent",
            // Only fills `Order::reagent`; an analysis is never graded on it.
            Remedy::Analysis => "water",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> crate::chem_data::ChemDb {
        crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    /// Falsified by judging a patient by shelf heading again: tricordrazine's
    /// Trauma-first listing made a poisoning take helbital and refuse
    /// dylovene.
    #[test]
    fn a_patient_takes_what_treats_their_body_and_nothing_else() {
        let db = db();
        let treats = |need: Need, key: &str| {
            Remedy::Treat(need).accepts(db.reagents.get(db.reagents.id_of(key).unwrap()))
        };
        assert!(treats(Need::Poisoning, "dylovene"));
        assert!(treats(Need::Poisoning, "calomel"), "a purge clears poison");
        assert!(!treats(Need::Poisoning, "helbital"));
        assert!(treats(Need::Bleeding, "helbital"));
        assert!(treats(Need::Bleeding, "bicaridine"));
        assert!(!treats(Need::Bleeding, "kelotane"));
        assert!(treats(Need::Concussion, "mannitol"));
        assert!(treats(Need::Concussion, "neurine"));
        assert!(!treats(Need::Concussion, "helbital"));
        assert!(treats(Need::Breathing, "dexalin"));
        assert!(
            !treats(Need::Breathing, "inaprovaline"),
            "headroom is not a repair"
        );
        assert!(!treats(Need::Burns, "space_cleaner"), "only medicine");
        assert!(treats(Need::Allergy, "diphenhydramine"));
        assert!(!treats(Need::Allergy, "dylovene"));
    }

    #[test]
    fn the_chemistry_decides_what_fixes_each_fault() {
        let db = db();
        let fixes = |remedy: Remedy, key: &str| {
            remedy.accepts(db.reagents.get(db.reagents.id_of(key).unwrap()))
        };
        assert!(fixes(Remedy::Suppressant, "carbon_dioxide"));
        assert!(fixes(Remedy::Suppressant, "firefighting_foam"));
        assert!(!fixes(Remedy::Suppressant, "chemical_foam"), "foam alone");
        assert!(!fixes(Remedy::Suppressant, "water"));
        assert!(fixes(Remedy::Heat, "pyrosium"));
        assert!(!fixes(Remedy::Heat, "ethanol"), "fuel is not a flame");
        assert!(fixes(Remedy::Charge, "teslium"));
        assert!(fixes(Remedy::Coolant, "cryostylane"));
        assert!(fixes(Remedy::Coolant, "ice"));
        assert!(fixes(Remedy::Sealant, "metal_foam"));
        assert!(
            !fixes(Remedy::Sealant, "chemical_foam"),
            "it has to set solid"
        );
        assert!(!fixes(Remedy::Sealant, "firefighting_foam"));
        assert!(fixes(Remedy::Pesticide, "sulfur"));
        assert!(fixes(Remedy::Pesticide, "amanitin"), "any poison will do");
        assert!(!fixes(Remedy::Pesticide, "water"));
        assert!(!fixes(Remedy::Pesticide, "dylovene"), "medicine never");
        assert!(fixes(Remedy::Sterilant, "sterilizine"));
        assert!(
            !fixes(Remedy::Sterilant, "space_cleaner"),
            "too weak for rot"
        );
        assert!(fixes(Remedy::Fertiliser, "ammonia"));
        assert!(fixes(Remedy::Fertiliser, "saltpetre"));
        assert!(!fixes(Remedy::Fertiliser, "sulfur"));
        assert!(!fixes(Remedy::Fertiliser, "water"));
        assert!(fixes(Remedy::Restraint, "pax"));
        assert!(fixes(Remedy::Restraint, "sonic_powder"));
        assert!(fixes(Remedy::Restraint, "flash_powder"));
        assert!(fixes(Remedy::Restraint, "sodium_thiopental"));
        assert!(
            !fixes(Remedy::Restraint, "chloral_hydrate"),
            "medicine never"
        );
        assert!(
            !fixes(Remedy::Restraint, "zombie_powder"),
            "contraband never"
        );
        assert!(!fixes(Remedy::Restraint, "water"));
        assert!(!fixes(Remedy::Analysis, "water"), "a report, not a reagent");
    }

    #[test]
    fn every_remedy_is_met_by_its_own_reference() {
        let db = db();
        let remedies = [
            Remedy::Suppressant,
            Remedy::Heat,
            Remedy::Charge,
            Remedy::Coolant,
            Remedy::Sealant,
            Remedy::Pesticide,
            Remedy::Sterilant,
            Remedy::Fertiliser,
            Remedy::Restraint,
            // Not `Analysis`: no reagent does that job, by design.
        ]
        .into_iter()
        .chain(Residue::ALL.into_iter().map(Remedy::Wash))
        .chain(
            [
                Need::Bleeding,
                Need::Burns,
                Need::Poisoning,
                Need::Breathing,
                Need::Concussion,
                Need::Allergy,
            ]
            .map(Remedy::Treat),
        );
        for remedy in remedies {
            let id = db
                .reagents
                .id_of(remedy.reference())
                .unwrap_or_else(|| panic!("{remedy:?} names an unknown reagent"));
            assert!(
                remedy.accepts(db.reagents.get(id)),
                "{remedy:?}'s own reference does not do the job"
            );
        }
    }
}
