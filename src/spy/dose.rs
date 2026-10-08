//! A covert swallowed dose and a disclosure grounded in the victim's body.
use super::*;
use crate::chem_data::ChemDb;
use chem_sim::{Route, Units};

#[derive(Clone, Debug, Deserialize)]
pub struct Dose {
    pub reagent: String,
    pub units: i32,
    pub purity: f32,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Medication {
    pub resident: String,
    pub dose: Option<Dose>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Dosing {
    pub drug: Dose,
    pub drink: Dose,
    pub medications: Vec<Medication>,
    pub disclosure: String,
    pub complaint: String,
}
impl Default for Dosing {
    fn default() -> Self {
        Self {
            drug: Dose {
                reagent: "space_drugs".into(),
                units: 18,
                purity: 0.8,
            },
            drink: Dose {
                reagent: "ethanol".into(),
                units: 8,
                purity: 1.0,
            },
            medications: Vec::new(),
            disclosure: "Ha! I sign for that assay locker. The Bridge code is all you need.".into(),
            complaint:
                "I feel strangely giddy. I only had {intake}. Can Security check what happened?"
                    .into(),
        }
    }
}

/// The ordinary exposure path handles absorption, reactions and later metabolism.
pub(super) fn ingest(
    op: &mut SpyOperation,
    script: &SpyScript,
    body: &mut Body,
    blood: &mut Bloodstream,
    db: &ChemDb,
) {
    let dosing = &script.mark.dosing;
    let medicine = dosing
        .medications
        .iter()
        .find(|m| Some(&m.resident) == op.mark.as_ref())
        .and_then(|m| m.dose.as_ref());
    let mut drink = Solution::unbounded();
    for part in std::iter::once(&dosing.drink)
        .chain(medicine)
        .chain(std::iter::once(&dosing.drug))
    {
        let _ = drink.add_profiled(
            db.reagent(&part.reagent),
            Units::whole(part.units),
            part.purity,
            7.0,
        );
    }
    op.known_intake = vec![format!(
        "a drink from Service ({})",
        db.reagents.get(db.reagent(&dosing.drink.reagent)).name
    )];
    if let Some(medicine) = medicine {
        op.known_intake.push(format!(
            "my usual {} from Medical",
            db.reagents.get(db.reagent(&medicine.reagent)).name
        ));
    }
    blood
        .0
        .receive(&mut drink, Route::Ingested, &mut body.0, &db.0);
    op.mark_dosed = true;
}

pub(super) fn respond(
    mut commands: Commands,
    script: Option<Res<Script>>,
    db: Res<ChemDb>,
    mut state: ResMut<SpyState>,
    residents: Query<
        (
            Entity,
            &crate::crew::CrewMember,
            &Transform,
            &Body,
            &Bloodstream,
        ),
        (With<StationResident>, Without<SpyOperative>),
    >,
    operatives: Query<(&Transform, &Body, Option<&Bloodstream>, &ControlOwner), With<SpyOperative>>,
    mut radio: ResMut<RadioLog>,
    sight: crate::utility_ai::CovertSight,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    if !op.mark_dosed {
        return;
    }
    let Some((entity, _, at, body, blood)) = residents
        .iter()
        .find(|(_, m, ..)| Some(&m.name) == op.mark.as_ref())
    else {
        return;
    };
    let euphoric = blood.0.status(StatusKind::Euphoric).intensity > 0.0;
    if euphoric && able(body, Some(blood)) {
        if !op.blood_reported {
            op.blood_reported = true;
            let text = script
                .mark
                .dosing
                .complaint
                .replace("{intake}", &op.known_intake.join(" and "));
            crate::speech::say(
                &mut commands,
                entity,
                &text,
                crate::speech::SpeechTone::Neutral,
            );
            radio.push(
                RadioEntry::new(RadioChannel::Lab, text)
                    .speaker(op.mark.as_deref().unwrap_or_default()),
            );
        }
        if !op.mark_lost
            && !op.has_access(&script)
            && op.phase == SpyPhase::TheftAttempt
            && op.custody == OperativeCustody::Free
            && op.recovering <= 0.0
        {
            if operatives
                .single()
                .is_ok_and(|(actor_at, body, blood, owner)| {
                    *owner == ControlOwner::UtilityAction
                        && able(body, blood)
                        && actor_at.translation.distance(at.translation) <= 3.0
                        && sight.can_see(&sight.boxes(), actor_at.translation, at.translation)
                })
            {
                op.rapport = script.mark.conversations;
                crate::speech::say(
                    &mut commands,
                    entity,
                    &script.mark.dosing.disclosure,
                    crate::speech::SpeechTone::Friendly,
                );
            }
        }
    } else if !op.has_access(&script) {
        let drug = db.reagent(&script.mark.dosing.drug.reagent);
        if blood.0.blood.volume_of(drug).is_zero() && blood.0.stomach.volume_of(drug).is_zero() {
            // Treatment or a missed encounter can deny the disclosure. Do not re-dose.
            op.mark_lost = true;
        }
    }
}
