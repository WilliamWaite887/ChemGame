//! Effect descriptions shared by the Field Manual and Analysis Reports.

use super::ChemDb;
use chem_sim::{Reagent, ReagentEffect, Route, TICK_SECONDS};

pub(crate) fn report_effects(db: &ChemDb, reagent: &Reagent) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(purpose) = &reagent.treats {
        lines.push(purpose.clone());
    }
    let material = reagent.material.description();
    if !material.is_empty() {
        lines.push(material);
    }
    if reagent.controlled {
        lines.push("Controlled reagent".into());
    }
    if let Some(profile) = &reagent.explosive {
        lines.push(format!(
            "Energetic hazard · {:.0} K · strength {:.1} · modifier {:.1}",
            profile.activation_temp.0, profile.strength, profile.modifier,
        ));
    }
    if let Some(temperature) = reagent.boils_at {
        lines.push(format!("Boils above {:.1} K", temperature.0));
    }
    if !reagent.effects.is_empty() {
        lines.push(format!("Body effects · {}", effect_list(&reagent.effects)));
    }
    for (key, amount) in &reagent.targeted_purges {
        let target = db
            .reagents
            .id_of(key)
            .map_or(key.as_str(), |id| db.reagents.get(id).name.as_str());
        lines.push(format!("Purges {amount} of {target} per tick from blood"));
    }
    for (name, threshold, effects) in [
        ("Overdose", reagent.overdose, &reagent.overdose_effects),
        (
            "Critical overdose",
            reagent.critical_overdose,
            &reagent.critical_effects,
        ),
    ] {
        if let Some(threshold) = threshold {
            let mut line = format!("{name} above {threshold} in blood");
            if !effects.is_empty() {
                line.push_str(&format!(" · {}", effect_list(effects)));
            }
            lines.push(line);
        }
    }
    if !reagent.after_effects.is_empty() {
        lines.push(format!(
            "After clearance · {}",
            effect_list(&reagent.after_effects)
        ));
    }
    if reagent.addictive > 0.0 {
        lines.push(format!("Habit-forming · strength {:.2}", reagent.addictive));
    }
    let has_body_effects = !reagent.effects.is_empty()
        || !reagent.targeted_purges.is_empty()
        || reagent.overdose.is_some()
        || reagent.critical_overdose.is_some()
        || !reagent.after_effects.is_empty()
        || reagent.addictive > 0.0;
    if has_body_effects {
        lines.push(format!(
            "Metabolism · {} per {TICK_SECONDS:.0}s tick",
            reagent.rate()
        ));
        let routes = [
            Route::Injected,
            Route::Ingested,
            Route::Patched,
            Route::Sprayed,
            Route::Touched,
            Route::Inhaled,
        ];
        let absorption = routes.map(|route| {
            format!(
                "{} {:.0}%",
                route.label(),
                route.absorbed().as_f32() * 100.0
            )
        });
        lines.push(format!("Absorbed · {}", absorption.join(", ")));
        if reagent
            .effects
            .iter()
            .any(|effect| matches!(effect, ReagentEffect::Contact(..)))
        {
            let multipliers =
                routes.map(|route| format!("{} ×{}", route.label(), route.contact_scale()));
            lines.push(format!("Contact damage · {}", multipliers.join(" · ")));
        }
        if reagent
            .effects
            .iter()
            .any(|effect| matches!(effect, ReagentEffect::TopicalHeal(..)))
        {
            lines.push("Topical healing applies to patches, sprays and splashes".into());
        }
    }
    for effect in &reagent.world_effects {
        lines.push(format!("When released · {}", world_effect_text(effect)));
    }
    if reagent.intentionally_inert {
        lines.push("Inert material".into());
    } else if lines.is_empty() {
        lines.push("No direct effects recorded".into());
    }
    lines
}

pub(crate) fn effect_list(effects: &[chem_sim::ReagentEffect]) -> String {
    effects
        .iter()
        .map(|effect| match effect {
            chem_sim::ReagentEffect::Heal(kind, amount) => {
                format!("heal {} {amount}/tick", kind.label().to_lowercase())
            }
            chem_sim::ReagentEffect::Harm(kind, amount) => {
                format!("deal {} {amount}/tick", kind.label().to_lowercase())
            }
            chem_sim::ReagentEffect::VolumeScaledHarm(kind, amount) => format!(
                "deal {} {amount}/tick per unit in blood",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Contact(kind, amount) => format!(
                "{} contact damage {amount}/10u",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::TopicalHeal(kind, amount) => format!(
                "heal {} {amount}/10u topically",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::ConditionalHeal {
                required,
                kind,
                amount,
            } => format!(
                "heal {} {amount}/tick while {}",
                kind.label().to_lowercase(),
                required.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::ConditionalHarm {
                existing,
                kind,
                amount,
            } => format!(
                "deal {} {amount}/tick while {} damage is already present",
                kind.label().to_lowercase(),
                existing.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::CriticalHeal(kind, amount) => format!(
                "heal {} {amount}/tick while critically injured",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Status {
                kind,
                seconds,
                intensity,
            } => format!("{} ({seconds:.0}s, x{intensity:.1})", kind.label()),
            chem_sim::ReagentEffect::DelayedStatus {
                after_ticks,
                kind,
                seconds,
                intensity,
            } => format!(
                "after {:.0}s: {} ({seconds:.0}s, x{intensity:.1})",
                *after_ticks as f32 * chem_sim::TICK_SECONDS,
                kind.label()
            ),
            chem_sim::ReagentEffect::AccumulatedHarm(kind, amount) => format!(
                "on final clearance: deal {} {amount} per exposure tick",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::DelayedHarm {
                after_ticks,
                kind,
                amount,
            } => format!(
                "after {:.0}s: deal {} {amount}/tick",
                *after_ticks as f32 * chem_sim::TICK_SECONDS,
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Counter {
                kind,
                seconds,
                intensity,
            } => format!(
                "clear {} ({seconds:.0}s, x{intensity:.1})",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Purge(amount) => {
                format!("purge {amount}u harmful reagents/tick")
            }
            chem_sim::ReagentEffect::MedicinePurge(amount) => {
                format!("purge {amount}u medicines/tick")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn world_effect_text(effect: &chem_sim::WorldEffect) -> String {
    match effect {
        chem_sim::WorldEffect::Clean { strength } => {
            format!("cleans residue/puddles x{strength:.1}")
        }
        chem_sim::WorldEffect::Corrode { strength } => {
            format!("corrodes reactive structures x{strength:.1}")
        }
        chem_sim::WorldEffect::Ignite { intensity, seconds } => {
            format!("ignites x{intensity:.1} for {seconds:.0}s")
        }
        chem_sim::WorldEffect::ReleaseSmoke { radius, seconds } => {
            format!("vents smoke {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Slippery { seconds, strength } if *strength < 1.0 => {
            format!("slippery underfoot at a run, for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Aura { status, radius, .. } => format!(
            "anyone within {radius:.1}m feels it: {}",
            status.label().to_lowercase()
        ),
        chem_sim::WorldEffect::Glow { radius, .. } => format!("glows, lighting {radius:.1}m"),
        chem_sim::WorldEffect::Electrify { .. } => {
            "shocks anyone standing in it; touching water carries the current".to_string()
        }
        chem_sim::WorldEffect::Sticky { .. } => {
            "drags at the feet of anyone wading through".to_string()
        }
        chem_sim::WorldEffect::Nourish { .. } => "feeds whatever is growing in it".to_string(),
        chem_sim::WorldEffect::Slippery { seconds, .. } => {
            format!("slippery enough to floor anyone who walks through it, for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Flammable { intensity, seconds } => {
            format!("flammable fuel x{intensity:.1} for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Chill { kelvin_per_unit } => {
            format!("chills surface {kelvin_per_unit:.1}K/u")
        }
        chem_sim::WorldEffect::Flash { radius, seconds } => {
            format!("blinding flash {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::ExpandFoam {
            radius,
            seconds,
            solid,
        } => {
            let kind = if *solid {
                "solid foam barrier"
            } else {
                "chemical foam"
            };
            format!("expands as {kind} {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Extinguish { radius, seconds } => {
            format!("extinguishes a {radius:.1}m area by {seconds:.0}s")
        }
    }
}
