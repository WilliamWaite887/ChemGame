//! The Grinder panel.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn grinder_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    catalog: Option<&ProduceCatalog>,
    hopper: Option<&Hopper>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    panel
        .spawn(label("Hopper", 13.0, TEXT_DIM))
        .insert(TooltipSource::new(
            "Raw extraction",
            "Grinder output contains impurities. Purify it in the Mixing Chamber.",
        ));
    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            let (Some(catalog), Some(hopper)) = (catalog, hopper) else {
                return;
            };
            if hopper.0.is_empty() {
                section.spawn(label("Empty", 14.0, TEXT_DIM));
                return;
            }

            // Grouped by kind: five separate "Poppy" rows tell the player
            // nothing a count does not.
            for kind in catalog.iter() {
                let count = hopper.0.iter().filter(|id| **id == kind.id).count();
                if count == 0 {
                    continue;
                }
                let yields = kind
                    .yields
                    .iter()
                    .map(|(id, amount)| format!("{amount} {}", db.reagents.get(*id).name))
                    .collect::<Vec<_>>()
                    .join(" + ");
                let [r, g, b] = kind.color;
                section.spawn(label(
                    format!("{count} × {:<20} → {yields}", kind.name),
                    14.0,
                    Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55),
                ));
            }
        });

    panel.spawn(row()).with_children(|row| {
        row.spawn(styled_button(
            "Grind one",
            PanelAction::Grind { all: false },
            ButtonTone::Primary,
        ));
        row.spawn(styled_button(
            "Grind all",
            PanelAction::Grind { all: true },
            ButtonTone::Primary,
        ));
    });

    container_readout(panel, db, container_entity, loaded, marked, reacting, true);
}
