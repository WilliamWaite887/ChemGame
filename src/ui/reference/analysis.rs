//! The physical sample and paperwork for an accepted Security order.
use super::{
    guide::{Instruction, Phase},
    waypoint::Destination,
    *,
};
use crate::{
    analysis_reports::{AnalysisReport, AnalyzerSnapshot, ClippedReport, ReportOutput, SampleId},
    containers::{ActiveHand, HeldBy},
    lab::DeliveryLane,
    local_input::presentation::{binding_label, combine_hands_label, InstructionBindings},
    settings::Settings,
};
use bevy::ecs::system::SystemParam;

type Samples<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static SampleId,
        &'static Container,
        Option<&'static InventorySlot>,
        Option<&'static HeldBy>,
        Option<&'static ClippedReport>,
        (
            Option<&'static InSlot>,
            Option<&'static InSlotB>,
            Option<&'static InSlotC>,
            Option<&'static Stored>,
            Option<&'static crate::bench::InBench>,
        ),
    ),
>;

type Papers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static AnalysisReport,
        Option<&'static InventorySlot>,
        Has<HeldBy>,
        Option<&'static Stored>,
        Option<&'static ReportOutput>,
    ),
>;

#[derive(SystemParam)]
pub(super) struct Lab<'w, 's> {
    samples: Samples<'w, 's>,
    papers: Papers<'w, 's>,
    hands: Query<'w, 's, &'static ActiveHand>,
    machines: Query<'w, 's, (&'static Machine, Option<&'static AnalyzerSnapshot>)>,
    loaded: Query<'w, 's, &'static InSlot, With<Container>>,
    settings: Option<Res<'w, Settings>>,
    bindings: Option<Res<'w, InstructionBindings>>,
}

fn step(text: impl Into<String>) -> Instruction {
    Instruction::new(Phase::Analyze, text)
}

impl Lab<'_, '_> {
    pub(super) fn instruction(
        &self,
        db: &ChemDb,
        player: Entity,
        open: Option<Entity>,
        requester: (Entity, &str, Option<DeliveryLane>),
        sample: Option<SampleId>,
    ) -> Instruction {
        let (recipient, name, lane) = requester;
        let Some((item, id, bottle, inventory, held, clipped, (a, b, c, stored, bench))) =
            sample.and_then(|sample| self.samples.iter().find(|(_, id, ..)| **id == sample))
        else {
            return step(format!(
                "Look for the original sample {name} left at the delivery counter."
            ))
            .toward(lane.map_or(Destination::Person(recipient), Destination::Window));
        };

        if inventory.is_some_and(|slot| slot.owner != player)
            || held.is_some_and(|held| held.0 != player)
        {
            return step("Someone else has the original sample. Ask them to pass it to you or finish the analysis.");
        }

        let interact = binding_label(
            "{interact}",
            self.settings
                .as_ref()
                .map_or(KeyCode::KeyE, |settings| settings.bindings.interact),
            self.bindings.as_deref(),
        );
        let active_hand = self.hands.get(player).copied().unwrap_or_default().0;
        let prepared = crate::orders::analysis_handover(Some(*id), Some(*id), clipped).is_ok();
        let in_hands = |slot: &InventorySlot| slot.slot.is_hand();
        let carried_paper = self
            .papers
            .iter()
            .filter_map(|(_, report, slot, ..)| {
                slot.filter(|slot| slot.owner == player && report.sample == id.0)
            })
            .max_by_key(|slot| in_hands(slot));
        let loose_paper = || {
            self.papers.iter().find(|(_, report, slot, held, ..)| {
                report.sample == id.0 && slot.is_none() && !held
            }).map(|(paper, _, _, _, stored, _)| {
                if let Some(stored) = stored {
                    step("Take the printed report out of storage.")
                        .toward(Destination::Machine(stored.0))
                } else {
                    let text = if open.is_some() {
                        format!("Close the machine panel, then use {interact} to pick up the printed report.")
                    } else {
                        format!("Use {interact} to pick up the printed report.")
                    };
                    step(text).toward(Destination::Item(paper))
                }
            })
        };

        if let Some(inventory) = inventory {
            if prepared {
                let hand = inventory.slot.hand();
                return if hand == Some(active_hand) {
                    Instruction::new(
                        Phase::ReturnSample,
                        format!("Use {interact} on {name} with the original bottle and report in your active hand."),
                    ).toward(Destination::Person(recipient))
                } else {
                    Instruction::new(
                        Phase::ReturnSample,
                        "Put the original bottle with its clipped report in your active hand.",
                    )
                };
            }
            if let Some(paper) = carried_paper {
                return if in_hands(inventory) && in_hands(paper) {
                    let combine = combine_hands_label(self.bindings.as_deref());
                    step(format!(
                        "{combine} to clip the printed report onto the original bottle."
                    ))
                } else {
                    step("Put the original bottle in one hand and its printed report in the other.")
                };
            }
            if let Some(pickup) = loose_paper() {
                return pickup;
            }
            if bottle.solution.is_empty() {
                return step("The original bottle is empty. Find the sample contents before using the Analyzer.");
            }
            if inventory.slot.hand() != Some(active_hand) {
                return step("Move the original sample to your active hand.");
            }
            if let Some(open) = open.filter(|&entity| self.is_analyzer(entity)) {
                let text = if self.loaded.iter().any(|slot| slot.0 == open) {
                    "Use Eject to clear the Analyzer so you can load the original sample.".into()
                } else {
                    format!("Close the Analyzer, then use {interact} with the sample in hand to load it.")
                };
                return step(text).toward(Destination::Machine(open));
            }
            let text = if clipped.is_some() {
                format!("The clipped report is for another sample. Use {interact} to load this bottle into the Analyzer.")
            } else {
                format!(
                    "Use {interact} with the original sample in hand to load it into the Analyzer."
                )
            };
            return step(text).toward(Destination::Equipment(MachineKind::Analyzer));
        }

        let mounted = a
            .map(|slot| slot.0)
            .or_else(|| b.map(|slot| slot.0))
            .or_else(|| c.map(|slot| slot.0))
            .or_else(|| stored.map(|slot| slot.0))
            .or_else(|| bench.map(|slot| slot.bench));
        if let Some(machine) = mounted {
            if let Ok((station, snapshot)) = self.machines.get(machine) {
                match station.kind {
                    MachineKind::Analyzer => {
                        let at_analyzer = |text| step(text).toward(Destination::Machine(machine));
                        if station.in_use_by.is_some_and(|actor| actor != player) {
                            return step(
                                "Another chemist is using the Analyzer with the original sample.",
                            );
                        }
                        if !prepared && carried_paper.is_none() {
                            if let Some(pickup) = loose_paper() {
                                return pickup;
                            }
                        }
                        if open != Some(machine) {
                            return at_analyzer(
                                "Open the Analyzer where the original sample is loaded.",
                            );
                        }
                        if prepared || carried_paper.is_some() {
                            return at_analyzer("Use Eject to take back the original sample.");
                        }
                        if bottle.solution.is_empty() {
                            return at_analyzer("The original bottle is empty. Find the sample contents before scanning.");
                        }
                        let scanned = snapshot.is_some_and(|scan| {
                            scan.item == item
                                && scan.report.sample == id.0
                                && scan.report.matches(&bottle.solution, db)
                        });
                        return if !scanned {
                            at_analyzer("Press Analyze to scan the original sample.")
                        } else if let Some((paper, ..)) =
                            self.papers.iter().find(|(_, _, _, _, _, output)| {
                                output.is_some_and(|output| output.0 == machine)
                            })
                        {
                            step("Pick up the sheet beside the Analyzer to clear its output before printing.")
                                .toward(Destination::Item(paper))
                        } else {
                            at_analyzer("Press Print Report to make a paper copy of the scan.")
                        };
                    }
                    MachineKind::DeliveryWindow => {
                        return step("Take the original sample out of the delivery tray.")
                            .toward(Destination::Machine(machine));
                    }
                    kind => {
                        return step(format!(
                            "Take the original sample out of the {}.",
                            kind.label()
                        ))
                        .toward(Destination::Machine(machine));
                    }
                }
            }
        }
        step(format!("Use {interact} to pick up the original sample."))
            .toward(Destination::Item(item))
    }

    fn is_analyzer(&self, entity: Entity) -> bool {
        self.machines
            .get(entity)
            .is_ok_and(|(machine, _)| machine.kind == MachineKind::Analyzer)
    }
}
