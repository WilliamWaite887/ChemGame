//! A single first-career lesson, driven by the local chemist's real work.
use super::guide::{Instruction, Phase};
use super::waypoint::Destination;
use super::*;
use crate::containers::{ActiveHand, LoadedBy, Stored};
use crate::lab::MachineSpotId;
use crate::local_input::presentation::{binding_label, InstructionBindings};
use crate::machines::{Buffer, ContainerStock, Filling};
use crate::utility_ai::{
    medical_stock::DOSE, AidBatchId, AidIntakes, AidState, JobDomain, PublicAidStatus,
    StockReading, MEDICAL_SHELF_DOSES,
};
use chem_sim::Solution;

pub(super) const NAME: &str = "Senior Chemist Vale";
pub(super) const INVITATION: &str =
    "Welcome to Chemistry. Medical is low on burn medicine. I'll walk you through a batch.";
const TARGET: Units = Units::whole(10);
const MEDICAL_INTAKE: &str = "medical.supply_intake";

#[derive(Resource, Default)]
pub(crate) struct NewSoloCareer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Restock {
    pub(in crate::ui) recipe: ReactionId,
    product: ReagentId,
}

impl Restock {
    pub(in crate::ui) fn batch(self) -> (ReagentId, Units) {
        (self.product, TARGET)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Work {
    restock: Restock,
    after: u64,
    sent: Option<AidBatchId>,
    refused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Progress {
    #[default]
    Waiting,
    Offer(Work),
    Working(Work),
    Shelved(u32),
    Dismissed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) struct State {
    progress: Progress,
    enabled: bool,
    cue: Option<Instruction>,
}

impl State {
    pub(in crate::ui) fn offered(&self) -> bool {
        self.enabled && matches!(self.progress, Progress::Offer(_))
    }

    pub(in crate::ui) fn start(&mut self) -> bool {
        if let Progress::Offer(work) = self.progress {
            if self.enabled {
                self.progress = Progress::Working(work);
                return true;
            }
        }
        false
    }

    pub(in crate::ui) fn dismiss(&mut self) {
        self.progress = Progress::Dismissed;
        self.cue = None;
    }

    pub(in crate::ui) fn restock(&self) -> Option<Restock> {
        match self.progress {
            Progress::Working(work) if self.enabled => Some(work.restock),
            _ => None,
        }
    }

    pub(in crate::ui) fn instruction(&self) -> Option<&Instruction> {
        self.cue.as_ref()
    }

    pub(super) fn finished(&self) -> bool {
        matches!(self.progress, Progress::Shelved(_))
    }
}

fn cue(phase: Phase, text: impl Into<String>, destination: Option<Destination>) -> Instruction {
    Instruction::new(phase, text).toward(destination)
}

type Glassware<'w, 's> = Query<
    'w,
    's,
    (
        &'static Container,
        Option<&'static InventorySlot>,
        Option<&'static LoadedBy>,
        Option<&'static InSlot>,
        Option<&'static Stored>,
        Option<&'static crate::labels::Label>,
    ),
>;

#[derive(SystemParam)]
pub(in crate::ui) struct Lab<'w, 's> {
    players: Query<
        'w,
        's,
        (
            Entity,
            &'static InteractionMode,
            Option<&'static ActiveHand>,
        ),
        With<LocalPlayer>,
    >,
    vessels: Glassware<'w, 's>,
    machines: Query<'w, 's, (&'static Machine, Option<&'static MachineSpotId>)>,
    packagers: Query<
        'w,
        's,
        (
            Entity,
            &'static Machine,
            &'static Buffer,
            &'static ContainerStock,
            Has<Filling>,
            Option<&'static LoadedBy>,
        ),
    >,
    shelves: Query<'w, 's, &'static PublicAidStatus>,
    intakes: Option<Res<'w, AidIntakes>>,
}

impl Lab<'_, '_> {
    fn burns(&self) -> Option<&StockReading> {
        self.shelves
            .iter()
            .find(|shelf| shelf.department == Department::Medical)
            .and_then(|shelf| shelf.stock.iter().find(|stock| stock.injury == "Burns"))
    }
}

pub(in crate::ui) fn update(
    new_career: Option<Res<NewSoloCareer>>,
    settings: Option<Res<crate::settings::Settings>>,
    bindings: Option<Res<InstructionBindings>>,
    shift: Res<Shift>,
    db: Res<ChemDb>,
    knowledge: Res<Knowledge>,
    lab: Lab,
    mut book: ResMut<BookView>,
) {
    if new_career.is_none() {
        return;
    }
    let Some(((player, mode, hand), intakes)) =
        lab.players.iter().next().zip(lab.intakes.as_deref())
    else {
        return;
    };
    let mut mentor = book.notebook.mentor.clone();
    mentor.enabled = settings
        .as_ref()
        .is_none_or(|settings| settings.mentor_guide);
    if let Progress::Waiting | Progress::Offer(_) = mentor.progress {
        let restock = db
            .reactions
            .find("kelotane")
            .filter(|recipe| knowledge.is_known(recipe.id))
            .zip(db.reagents.id_of("kelotane"));
        if shift.accepting_orders || shift.called {
            mentor.dismiss();
        } else if let Some((burns, (recipe, product))) = lab.burns().zip(restock) {
            mentor.progress = if burns.doses <= 1 && burns.incoming < DOSE {
                Progress::Offer(Work {
                    restock: Restock {
                        recipe: recipe.id,
                        product,
                    },
                    after: intakes.iter().map(|batch| batch.id.0).max().unwrap_or(0),
                    sent: None,
                    refused: false,
                })
            } else {
                Progress::Dismissed
            };
        }
    }

    if let Progress::Working(mut work) = mentor.progress {
        mentor.progress =
            settle(&mut work, intakes, player).map_or(Progress::Working(work), Progress::Shelved);
    }
    mentor.cue = if mentor.enabled {
        match mentor.progress {
            Progress::Working(work) if work.sent.is_some() => Some(cue(
                Phase::Wait,
                "Sent to Medical. Staff will collect and assess your batch.",
                None,
            )),
            Progress::Working(work) => Some(next_step(
                work,
                &db,
                &lab,
                player,
                mode.claimed_machine(),
                hand.copied().unwrap_or_default().0,
                settings.as_deref(),
                bindings.as_deref(),
            )),
            Progress::Shelved(doses) => {
                let dose = if doses == 1 { "dose" } else { "doses" };
                let follow_up = if shift.accepting_orders || shift.called {
                    "Good work."
                } else {
                    "When you're ready for requests, use the Standing Board."
                };
                Some(cue(
                    Phase::Restocked,
                    format!("Medical shelved {doses} burn {dose}. {follow_up}"),
                    None,
                ))
            }
            _ => None,
        }
    } else {
        None
    };
    if book.notebook.mentor != mentor {
        book.notebook.mentor = mentor;
    }
}

fn labelled(label: Option<&crate::labels::Label>) -> bool {
    label.is_some_and(|label| kelotane_label(&label.0))
}

fn kelotane_label(label: &str) -> bool {
    label.trim().eq_ignore_ascii_case("Kelotane")
}

fn settle(work: &mut Work, intakes: &AidIntakes, player: Entity) -> Option<u32> {
    if work.sent.is_none() {
        work.sent = intakes
            .iter()
            .filter(|batch| {
                batch.id.0 > work.after
                    && batch.provenance.domain == JobDomain::Medical
                    && batch.provenance.contributor == player
            })
            .min_by_key(|batch| {
                let labelled = batch
                    .provenance
                    .claimed_label
                    .as_deref()
                    .is_some_and(kelotane_label);
                (!labelled, batch.id)
            })
            .map(|batch| batch.id);
    }
    let batch = intakes.get(work.sent?)?;
    if let Some((reagent, amount)) = batch.single_reagent_shelved {
        if reagent == work.restock.product
            && amount >= DOSE
            && batch
                .provenance
                .claimed_label
                .as_deref()
                .is_some_and(kelotane_label)
        {
            return Some((amount.raw() / DOSE.raw()) as u32);
        }
    }
    if !matches!(
        batch.state,
        AidState::AwaitingAssessment | AidState::Accepted
    ) {
        work.after = batch.id.0;
        work.sent = None;
        work.refused = true;
    }
    None
}

fn next_step(
    work: Work,
    db: &ChemDb,
    lab: &Lab,
    player: Entity,
    open: Option<Entity>,
    active: crate::containers::Hand,
    settings: Option<&crate::settings::Settings>,
    bindings: Option<&InstructionBindings>,
) -> Instruction {
    let medical = Some(Destination::Spot(MEDICAL_INTAKE));
    let rack = Some(Destination::Spot("rack.main"));
    let key = |token, default, binding: fn(&crate::settings::Bindings) -> KeyCode| {
        binding_label(
            token,
            settings.map_or(default, |settings| binding(&settings.bindings)),
            bindings,
        )
    };
    let interact = key("{interact}", KeyCode::KeyE, |bindings| bindings.interact);
    let label_key = key("{label}", KeyCode::KeyL, |bindings| bindings.label);
    let at_medical = |entity| {
        lab.machines
            .get(entity)
            .is_ok_and(|(_, id)| id.is_some_and(|id| id.0 == MEDICAL_INTAKE))
    };
    let at_chem = |entity| {
        lab.machines
            .get(entity)
            .is_ok_and(|(machine, _)| machine.kind == MachineKind::ChemMaster5000)
    };
    let beakers = || {
        lab.vessels.iter().filter(|(vessel, ..)| {
            matches!(
                vessel.kind,
                ContainerKind::Beaker | ContainerKind::LargeBeaker
            )
        })
    };
    let own_contents = |loaded| crate::inspection::loaded_by(loaded, Some(player));
    let pure_batch = |solution: &Solution, amount| {
        solution.len() == 1 && solution.contains_at_least(work.restock.product, amount)
    };
    let shelf_full = lab.burns().is_some_and(|burns| {
        burns
            .doses
            .saturating_add((burns.incoming.raw() / DOSE.raw()).max(0) as u32)
            >= MEDICAL_SHELF_DOSES
    });

    let in_medical = |stored: Option<&Stored>| stored.is_some_and(|stored| at_medical(stored.0));
    let in_carry = |slot: Option<&InventorySlot>| slot.is_some_and(|slot| slot.owner == player);
    let in_active_hand =
        |slot: Option<&InventorySlot>| slot.and_then(|slot| slot.slot.hand()) == Some(active);
    let medical_open = open.is_some_and(at_medical);
    if beakers().any(|(_, _, _, _, stored, _)| in_medical(stored)) {
        return if medical_open {
            cue(
                Phase::Fix,
                "Take your beaker back out before donating. Bring the Kelotane to the Packager.",
                None,
            )
        } else {
            cue(
                Phase::Fix,
                format!("Open the Medical supply intake with {interact} to take your beaker back."),
                medical,
            )
        };
    }

    let bottles = || {
        lab.vessels.iter().filter(|(vessel, _, loaded, ..)| {
            vessel.kind == ContainerKind::Bottle
                && own_contents(*loaded)
                && pure_batch(&vessel.solution, DOSE)
        })
    };
    let stored_bottle = bottles()
        .filter(|(_, _, _, _, stored, _)| in_medical(*stored))
        .min_by_key(|(_, _, _, _, _, label)| !labelled(*label));
    let carried_bottle = bottles()
        .filter(|(_, slot, ..)| in_carry(*slot))
        .min_by_key(|(_, slot, ..)| !in_active_hand(*slot));
    let bottled = stored_bottle.is_some() || carried_bottle.is_some();

    if let Some((machine, _, buffer, stock, filling, loaded)) = lab
        .packagers
        .iter()
        .find(|(_, machine, ..)| machine.kind == MachineKind::Packager)
    {
        let using_packager = open == Some(machine);
        let slotted_beaker =
            beakers().find(|(_, _, _, slot, ..)| slot.is_some_and(|slot| slot.0 == machine));
        let can_pour = slotted_beaker.is_some_and(|(beaker, _, loaded, ..)| {
            (using_packager || own_contents(loaded)) && pure_batch(&beaker.solution, DOSE)
        });
        let ready_to_package =
            (using_packager || own_contents(loaded)) && pure_batch(&buffer.0, DOSE);
        let take_beaker = bottled && slotted_beaker.is_some();
        let recover_beaker = using_packager && slotted_beaker.is_some();
        if take_beaker || (!bottled && (filling || ready_to_package || can_pour || recover_beaker))
        {
            return if !using_packager {
                cue(
                    Phase::Package,
                    format!("Press {interact} to open the Packager."),
                    Some(Destination::Machine(machine)),
                )
            } else if take_beaker {
                cue(
                    Phase::Package,
                    "Use Eject to take your beaker back before you deliver the bottle.",
                    None,
                )
            } else if filling {
                cue(Phase::Package, "Wait for the bottle to fill.", None)
            } else if ready_to_package {
                if stock.count(ContainerKind::Bottle) == 0 {
                    cue(
                        Phase::Fix,
                        "The Packager is out of bottles. Use Restock on the Bottle card.",
                        None,
                    )
                } else {
                    cue(Phase::Package, format!("Select Bottle and {TARGET}, then press Package. It'll label the bottle Kelotane."), None)
                }
            } else if can_pour && buffer.0.iter().all(|(id, _)| id == work.restock.product) {
                cue(
                    Phase::Package,
                    "Choose Pour into vessel to move the Kelotane out of your beaker.",
                    None,
                )
            } else if can_pour {
                cue(
                    Phase::Fix,
                    "Clear the old contents with Empty vessel before pouring your Kelotane.",
                    None,
                )
            } else {
                cue(
                    Phase::Prepare,
                    "Eject the beaker and take it to ChemMaster to prepare the batch.",
                    None,
                )
            };
        }
    }

    if let Some((_, _, _, _, _, label)) = stored_bottle {
        return if shelf_full {
            cue(
                Phase::Fix,
                "Medical's burn shelf is full. Take your bottle back from the intake.",
                medical,
            )
        } else if !labelled(label) {
            cue(
                Phase::Fix,
                format!("Take the bottle out of the intake. Use {label_key} to label it Kelotane."),
                medical,
            )
        } else if medical_open {
            cue(
                Phase::Restock,
                "Press Donate to send the Kelotane to Medical.",
                None,
            )
        } else {
            cue(
                    Phase::Restock,
                    format!("The bottle is loaded. Press {interact} again to open the Medical supply intake."),
                    medical,
                )
        };
    }

    if let Some((_, slot, _, _, _, label)) = carried_bottle {
        return if shelf_full {
            cue(
                Phase::Fix,
                "Medical's burn shelf is full. Keep the bottle for later.",
                None,
            )
        } else if !in_active_hand(slot) {
            cue(
                Phase::Prepare,
                "Move the Kelotane bottle to your active hand.",
                None,
            )
        } else if !labelled(label) {
            cue(
                Phase::Prepare,
                format!("Use {label_key} on the bottle and enter Kelotane."),
                None,
            )
        } else {
            cue(Phase::Restock, format!("Take the bottle to the Medical supply intake in Shared Storage. Use {interact} to load it."), medical)
        };
    }

    let carried = || beakers().filter(|(_, slot, ..)| in_carry(*slot));
    if let Some((_, slot, ..)) = carried()
        .filter(|(vessel, _, loaded, ..)| {
            own_contents(*loaded) && pure_batch(&vessel.solution, TARGET)
        })
        .min_by_key(|(_, slot, ..)| !in_active_hand(*slot))
    {
        return if !in_active_hand(slot) {
            cue(
                Phase::Package,
                "Move the Kelotane beaker to your active hand.",
                None,
            )
        } else if open.is_some_and(|machine| lab.packagers.get(machine).is_ok()) {
            cue(
                Phase::Package,
                format!(
                    "Close the Packager, then use {interact} with the beaker in hand to load it."
                ),
                None,
            )
        } else {
            cue(Phase::Package, format!("Take the beaker to the Packager in Analysis. Use {interact} to load it so you can bottle the Kelotane and keep your beaker."), Some(Destination::Spot("packager.main")))
        };
    }

    let loaded_beaker = beakers()
        .filter_map(|(vessel, _, loaded, slot, ..)| {
            let machine = slot
                .map(|slot| slot.0)
                .filter(|machine| at_chem(*machine))?;
            (Some(machine) == open || vessel.solution.is_empty() || own_contents(loaded))
                .then_some((machine, vessel))
        })
        .min_by_key(|(machine, _)| Some(*machine) != open);
    if let Some((machine, vessel)) = loaded_beaker {
        return if Some(machine) != open {
            cue(
                Phase::Prepare,
                format!("The beaker is loaded. Press {interact} again to open ChemMaster."),
                Some(Destination::Machine(machine)),
            )
        } else if pure_batch(&vessel.solution, TARGET) {
            cue(
                Phase::Prepare,
                "Eject the Kelotane beaker from ChemMaster and take it in hand.",
                None,
            )
        } else {
            mix_step(work.restock, db, &vessel.solution)
        };
    }

    if let Some((_, slot, ..)) = carried()
        .filter(|(vessel, _, loaded, ..)| {
            vessel.solution.is_empty()
                || (own_contents(*loaded)
                    && mix_step(work.restock, db, &vessel.solution).phase != Phase::Fix)
        })
        .min_by_key(|(_, slot, ..)| !in_active_hand(*slot))
    {
        if !in_active_hand(slot) {
            return cue(Phase::Prepare, "Move a beaker to your active hand.", None);
        }
        if open.is_some_and(at_chem) {
            return cue(
                Phase::Prepare,
                format!(
                    "Close ChemMaster, then use {interact} with the beaker in hand to load it."
                ),
                None,
            );
        }
        return cue(
            Phase::Prepare,
            format!("Load the beaker into ChemMaster with {interact}."),
            Some(Destination::Equipment(MachineKind::ChemMaster5000)),
        );
    }
    let reason = if work.refused {
        "Medical couldn't shelve a full Kelotane dose. Check the shelf, then"
    } else if carried().next().is_some() {
        "Set the old batch aside, then"
    } else {
        return cue(
            Phase::Prepare,
            format!("At the Glassware Rack, aim at a clean beaker and press {interact}."),
            rack,
        );
    };
    cue(
        Phase::Fix,
        format!("{reason} pick up a clean beaker from the Glassware Rack with {interact}."),
        rack,
    )
}

fn mix_step(restock: Restock, db: &ChemDb, solution: &Solution) -> Instruction {
    let recipe = db.reactions.get(restock.recipe);
    let fix = || {
        cue(
            Phase::Fix,
            "This batch won't make the right mix. Eject it, set it aside, and load a clean beaker.",
            None,
        )
    };
    let product = solution.volume_of(restock.product);
    if product >= TARGET
        || solution.iter().any(|(id, _)| {
            id != restock.product && !recipe.reactants.iter().any(|(input, _)| *input == id)
        })
    {
        return fix();
    }
    let Some(batch) = Batch::for_product(recipe, restock.product, TARGET - product) else {
        return fix();
    };
    let Some(pours) = recipe
        .reactants
        .iter()
        .map(|(id, ratio)| {
            let remaining = batch.input(*ratio)? - solution.volume_of(*id);
            if remaining < Units::ZERO {
                return None;
            }
            Some((*id, remaining))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return fix();
    };
    match pours.into_iter().find(|(_, amount)| amount.is_positive()) {
        Some((id, amount)) => cue(
            Phase::Prepare,
            format!(
                "Set the amount to {amount}, then dispense {} at ChemMaster.",
                db.reagents.get(id).name
            ),
            None,
        ),
        None => cue(Phase::Wait, "Wait for the mix to form Kelotane.", None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::Hand;
    use crate::utility_ai::{AidProvenance, AidRefusal, StockLevel, StockReading};

    fn lab() -> (App, Entity) {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../../assets/data/chem.reagents.ron"),
            include_str!("../../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let db = ChemDb(data);
        let mut intakes = AidIntakes::default();
        crate::utility_ai::medical_stock::seed_starter_stock(&mut intakes, &db);
        let mut app = App::new();
        app.insert_resource(Knowledge::new(&db.0))
            .insert_resource(db)
            .insert_resource(intakes)
            .init_resource::<NewSoloCareer>()
            .init_resource::<BookView>()
            .init_resource::<Shift>()
            .init_resource::<crate::settings::Settings>()
            .init_resource::<super::super::guide::Readout>()
            .add_systems(Update, (update, super::super::guide::update).chain());
        let world = app.world_mut();
        world.spawn(PublicAidStatus {
            department: Department::Medical,
            state: None,
            claimed_label: None,
            stock: vec![StockReading {
                injury: "Burns".into(),
                level: StockLevel::Low,
                doses: 1,
                remaining: DOSE,
                partial: Units::ZERO,
                incoming: Units::ZERO,
                shared: false,
                ..Default::default()
            }],
            notice: None,
        });
        let player = world
            .spawn((
                LocalPlayer,
                InteractionMode::Roaming,
                ActiveHand(Hand::Right),
            ))
            .id();
        (app, player)
    }

    fn mentor(app: &App) -> &State {
        &app.world().resource::<BookView>().notebook.mentor
    }

    fn start(app: &mut App) {
        app.update();
        assert!(mentor(app).offered());
        let mut book = app.world_mut().resource_mut::<BookView>();
        book.open_guide_in_book(InteractionMode::ReadingBook(None));
        assert_eq!(book.notebook.tab, Tab::Guide);
        assert_eq!(
            book.notebook.drawer,
            Some(InteractionMode::ReadingBook(None))
        );
        assert!(book.notebook.mentor.start());
        app.update();
    }

    fn instruction(app: &App) -> &str {
        &app.world()
            .resource::<super::super::guide::Readout>()
            .instruction
            .as_ref()
            .unwrap()
            .text
    }

    #[test]
    fn the_mentor_bottles_the_batch_and_recovers_the_beaker_before_donation() {
        let (mut app, player) = lab();
        start(&mut app);
        assert!(instruction(&app).contains("Glassware Rack"));
        let silicon = app.world().resource::<ChemDb>().reagent("silicon");
        let kelotane = app.world().resource::<ChemDb>().reagent("kelotane");
        let chem = app
            .world_mut()
            .spawn(Machine::new(MachineKind::ChemMaster5000))
            .id();
        let packager = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Packager),
                Buffer(Solution::unbounded()),
                ContainerStock::starting(),
            ))
            .id();
        let intake = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::SupplyIntake),
                MachineSpotId("medical.supply_intake".into()),
            ))
            .id();
        let hand = InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Right),
        };
        let vessel = app
            .world_mut()
            .spawn((Container::new(ContainerKind::Beaker), hand))
            .id();
        app.update();
        assert!(instruction(&app).contains("Load the beaker into ChemMaster"));

        app.world_mut()
            .entity_mut(vessel)
            .remove::<InventorySlot>()
            .insert(InSlot(chem));
        app.update();
        assert!(instruction(&app).contains("Press E again to open ChemMaster"));
        assert_eq!(
            mentor(&app).cue.as_ref().unwrap().destination,
            Some(Destination::Machine(chem))
        );
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::UsingMachine(chem));
        app.update();
        assert!(instruction(&app).contains("5u"));
        let _ = app
            .world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution
            .add(silicon, Units::whole(5));
        app.update();
        assert!(instruction(&app).contains("5u") && instruction(&app).contains("Carbon"));
        let _ = app
            .world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution
            .add(silicon, Units::whole(1));
        app.update();
        assert!(instruction(&app).contains("load a clean beaker"));

        let mut solution = Solution::unbounded();
        let _ = solution.add(kelotane, TARGET);
        app.world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution = solution.clone();
        app.world_mut()
            .entity_mut(vessel)
            .insert(LoadedBy(vec![player]));
        app.update();
        assert!(instruction(&app).contains("Eject"));
        app.world_mut()
            .entity_mut(vessel)
            .remove::<InSlot>()
            .insert(hand);
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Roaming);
        app.update();
        assert!(instruction(&app).contains("Packager in Analysis"));

        app.world_mut()
            .entity_mut(vessel)
            .remove::<InventorySlot>()
            .insert(Stored(intake));
        app.update();
        assert!(instruction(&app).contains("take your beaker back"));
        app.world_mut()
            .entity_mut(vessel)
            .remove::<Stored>()
            .insert(InSlot(packager));
        app.update();
        assert!(instruction(&app).contains("open the Packager"));
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::UsingMachine(packager));
        app.update();
        assert!(instruction(&app).contains("Choose Pour into vessel"));

        app.world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution
            .clear();
        app.world_mut().entity_mut(vessel).remove::<LoadedBy>();
        app.world_mut().get_mut::<Buffer>(packager).unwrap().0 = solution.clone();
        app.world_mut()
            .entity_mut(packager)
            .insert(LoadedBy(vec![player]));
        app.update();
        assert!(instruction(&app).contains("Select Bottle and 10u"));

        app.world_mut()
            .get_mut::<Buffer>(packager)
            .unwrap()
            .0
            .clear();
        let mut bottle = Container::new(ContainerKind::Bottle);
        let _ = bottle.solution.add(kelotane, TARGET);
        let bottle = app
            .world_mut()
            .spawn((
                bottle,
                hand,
                LoadedBy(vec![player]),
                crate::labels::Label("Kelotane".into()),
            ))
            .id();
        app.update();
        assert!(instruction(&app).contains("Use Eject to take your beaker back"));
        app.world_mut()
            .entity_mut(vessel)
            .remove::<InSlot>()
            .insert(InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Left),
            });
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Roaming);
        app.update();
        assert!(instruction(&app).starts_with("Take the bottle"));
        assert!(instruction(&app).contains("Shared Storage"));

        app.world_mut()
            .entity_mut(bottle)
            .remove::<InventorySlot>()
            .insert(Stored(intake));
        app.update();
        assert!(instruction(&app).contains("Press E again to open the Medical supply intake"));
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::UsingMachine(intake));
        app.update();
        assert!(instruction(&app).starts_with("Press Donate"));

        app.world_mut().despawn(bottle);
        let mut aid = app.world_mut().resource_mut::<AidIntakes>();
        let id = aid
            .offer(
                JobDomain::Medical,
                AidProvenance {
                    contributor: player,
                    claimed_label: Some("Kelotane".into()),
                    offered_at: 1.0,
                    domain: JobDomain::Medical,
                },
                solution,
            )
            .unwrap();
        app.update();
        assert!(instruction(&app).starts_with("Sent to Medical"));
        let mut aid = app.world_mut().resource_mut::<AidIntakes>();
        aid.assess(id, Ok(())).unwrap();
        aid.claim_payout(id).unwrap();
        app.update();
        assert!(instruction(&app).starts_with("Sent to Medical"));
        let mut aid = app.world_mut().resource_mut::<AidIntakes>();
        aid.shelve_settled();
        // A medic may use it before the next UI update.
        aid.take_dose(id, TARGET).unwrap();
        app.update();
        assert!(instruction(&app).starts_with("Medical shelved 2 burn doses"));
        assert_eq!(
            app.world().get::<InventorySlot>(vessel).unwrap().owner,
            player
        );
        assert!(app
            .world()
            .get::<Container>(vessel)
            .unwrap()
            .solution
            .is_empty());
    }

    #[test]
    fn the_pilot_respects_opt_out_dismissal_and_career_boundary() {
        let (mut app, _) = lab();
        app.world_mut().remove_resource::<NewSoloCareer>();
        app.update();
        assert!(!mentor(&app).offered());
        app.world_mut().init_resource::<NewSoloCareer>();
        start(&mut app);
        app.world_mut()
            .resource_mut::<crate::settings::Settings>()
            .mentor_guide = false;
        app.update();
        assert!(mentor(&app).instruction().is_none());
        assert!(!app.world().resource::<BookView>().guide_active());
        app.world_mut()
            .resource_mut::<crate::settings::Settings>()
            .mentor_guide = true;
        app.update();
        assert!(instruction(&app).contains("Glassware Rack"));
        app.world_mut()
            .resource_mut::<BookView>()
            .notebook
            .mentor
            .dismiss();
        app.update();
        assert!(!mentor(&app).offered() && mentor(&app).instruction().is_none());
    }

    #[test]
    fn a_refused_batch_returns_to_preparation() {
        let (mut app, player) = lab();
        start(&mut app);
        let kelotane = app.world().resource::<ChemDb>().reagent("kelotane");
        let mut solution = Solution::unbounded();
        let _ = solution.add(kelotane, TARGET);
        let mut aid = app.world_mut().resource_mut::<AidIntakes>();
        let id = aid
            .offer(
                JobDomain::Medical,
                AidProvenance {
                    contributor: player,
                    claimed_label: Some("Kelotane".into()),
                    offered_at: 1.0,
                    domain: JobDomain::Medical,
                },
                solution,
            )
            .unwrap();
        aid.assess(id, Err(AidRefusal::LabelMismatch)).unwrap();
        app.update();
        assert!(!mentor(&app).finished());
        assert!(instruction(&app).contains("couldn't shelve"));
    }
}
