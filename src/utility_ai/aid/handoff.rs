use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};

use bevy::prelude::*;
use chem_sim::{Solution, Units};
use serde::{Deserialize, Serialize};

use crate::chem_data::ChemDb;
use crate::containers::{Container, Stored};
use crate::labels::Label;
use crate::machines::{donation_slots, DonationSealed, DonationSlot, IntakeDepartment};
use crate::orders::{Department, Remedy};

use super::{class_room, donation_problem, treated_classes, AidIntakes, JobDomain};
use crate::utility_ai::{botany::BotanyWorkState, medical_stock, supply::DepartmentSupplies};

pub(super) type ShelfRoom = HashMap<Remedy, Units>;

#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DonationReview {
    pub revision: u64,
    pub pending: bool,
    #[entities]
    pub bottles: Vec<BottleReview>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, bevy::ecs::entity::MapEntities)]
pub(crate) struct BottleReview {
    #[entities]
    pub bottle: Entity,
    pub take: Units,
    pub keep: Units,
    pub problem: Option<String>,
}

impl DonationReview {
    pub fn can_donate(&self) -> bool {
        self.bottles.iter().any(|bottle| bottle.take.is_positive())
    }

    pub fn leaves_bottles(&self) -> bool {
        self.bottles
            .iter()
            .any(|bottle| bottle.keep.is_positive() || bottle.problem.is_some())
    }
}

pub(super) struct BottleFit {
    pub portion: Solution,
    pub stock: Vec<(Remedy, Units)>,
    pub problem: Option<String>,
}

pub(super) fn contributions(
    department: Department,
    contents: &Solution,
    claim: Option<&str>,
    db: &ChemDb,
) -> Vec<(Remedy, Units)> {
    if department == Department::Medical {
        return claim
            .map_or_else(Vec::new, |label| treated_classes(db, label))
            .into_iter()
            .map(|index| {
                (
                    Remedy::Stock(medical_stock::CLASSES[index].0),
                    contents.total_volume(),
                )
            })
            .collect();
    }
    crate::utility_ai::stock_classes(department)
        .iter()
        .filter_map(|&class| {
            let amount: Units = contents
                .iter()
                .filter(|(id, _)| {
                    crate::utility_ai::supply::stock_matches(
                        department,
                        class,
                        db.reagents.get(*id),
                    )
                })
                .map(|(_, amount)| amount)
                .sum();
            amount.is_positive().then_some((class, amount))
        })
        .collect()
}

/// Fit one physical pour and debit the shared tray budget by the amounts
/// actually moved. A mixed bottle keeps its proportions, including rounding.
pub(super) fn fit_bottle(
    department: Department,
    contents: &Solution,
    claim: Option<&str>,
    ceiling: Units,
    room: &mut ShelfRoom,
    db: &ChemDb,
) -> BottleFit {
    let blocked = |problem| BottleFit {
        portion: Solution::unbounded(),
        stock: Vec::new(),
        problem: Some(problem),
    };
    if let Some(problem) = donation_problem(department, contents, claim, db) {
        return blocked(problem.into());
    }
    let medical = department == Department::Medical;
    let total = contents.total_volume();
    if medical && total < medical_stock::DOSE {
        return blocked("Minimum dose is 5u".into());
    }
    let full = contributions(department, contents, claim, db);
    if full.is_empty() {
        return blocked("No eligible stock category".into());
    }
    let room_for = |class| room.get(&class).copied().unwrap_or(Units::ZERO);
    let step = if medical {
        medical_stock::DOSE
    } else {
        Units::from_raw(1)
    };
    let round = |amount: Units| Units::from_raw(amount.raw() / step.raw() * step.raw());
    let mut take = round(total.min(ceiling));
    let mut estimate = take;
    let mut limiting = full[0].0;
    for &(class, amount) in &full {
        let available = room_for(class);
        if available < step {
            let name = crate::utility_ai::supply::stock_name(department, class);
            if medical && available.is_positive() {
                return blocked(format!("{name} requires a 5u dose ({available} free)"));
            }
            return blocked(format!("{name} at capacity"));
        }
        let share = if medical {
            available
        } else if available < amount {
            let raw = i64::from(total.raw()) * i64::from(available.raw()) / i64::from(amount.raw());
            Units::from_raw(raw as i32)
        } else {
            total
        };
        if share < estimate {
            estimate = share;
            limiting = class;
        }
    }
    while take.is_positive() {
        let portion = contents.clone().split(take);
        let stock = contributions(department, &portion, claim, db);
        if stock.is_empty() {
            break;
        }
        if let Some(&(overflow, _)) = stock
            .iter()
            .find(|&&(class, amount)| amount > room_for(class))
        {
            limiting = overflow;
            take = round(estimate).min(take - step);
            continue;
        }
        for &(category, amount) in &stock {
            *room.entry(category).or_default() -= amount;
        }
        return BottleFit {
            portion,
            stock,
            problem: None,
        };
    }
    let name = crate::utility_ai::supply::stock_name(department, limiting);
    blocked(format!("{name} has room for {}", room_for(limiting)))
}

pub(super) fn shelf_room(
    department: Department,
    intakes: &AidIntakes,
    incoming: Option<&medical_stock::MedicalIncoming>,
    supplies: Option<&DepartmentSupplies>,
    botany: Option<&BotanyWorkState>,
    include_intake: bool,
    db: &ChemDb,
) -> ShelfRoom {
    let mut room = if department == Department::Medical {
        super::medical_room(intakes, incoming, db)
            .into_iter()
            .zip(medical_stock::CLASSES)
            .map(|(room, (need, ..))| (Remedy::Stock(need), room))
            .collect()
    } else {
        crate::utility_ai::stock_classes(department)
            .iter()
            .map(|&class| {
                (
                    class,
                    class_room(department, class, supplies, botany)
                        .unwrap_or(crate::utility_ai::supply::CAPACITY),
                )
            })
            .collect::<ShelfRoom>()
    };
    if include_intake {
        for (class, amount) in reserved(department, intakes, db) {
            let available = room.entry(class).or_default();
            *available = (*available - amount).clamp_non_negative();
        }
    }
    room
}

fn reserved(department: Department, intakes: &AidIntakes, db: &ChemDb) -> ShelfRoom {
    let mut reserved = ShelfRoom::new();
    for batch in intakes
        .on_counter(JobDomain::from_department(department))
        .filter(|batch| {
            matches!(
                batch.state,
                super::AidState::AwaitingAssessment | super::AidState::Accepted
            )
        })
    {
        for (class, amount) in contributions(
            department,
            &batch.contents,
            batch.provenance.claimed_label.as_deref(),
            db,
        ) {
            *reserved.entry(class).or_default() += amount;
        }
    }
    reserved
}

pub(super) fn readings(
    department: Department,
    intakes: &AidIntakes,
    incoming: Option<&medical_stock::MedicalIncoming>,
    supplies: Option<&DepartmentSupplies>,
    botany: Option<&BotanyWorkState>,
    db: &ChemDb,
) -> Vec<super::StockReading> {
    let mut legacy = match department {
        Department::Medical => crate::utility_ai::medical::shelf_readiness(intakes, db),
        Department::Botany => botany.map_or_else(Vec::new, |botany| {
            crate::utility_ai::botany::shelf_readings(botany, None)
        }),
        _ => Vec::new(),
    };
    let room = shelf_room(department, intakes, incoming, supplies, botany, true, db);
    let reserved = reserved(department, intakes, db);
    crate::utility_ai::stock_classes(department)
        .iter()
        .map(|&class| {
            let name = crate::utility_ai::supply::stock_name(department, class);
            let later = supplies.is_some_and(|supplies| !supplies.class_online(department, class));
            let capacity = match class {
                Remedy::Stock(_) => medical_stock::DOSE * super::MEDICAL_SHELF_DOSES as i32,
                Remedy::Pesticide | Remedy::Sterilant => {
                    crate::utility_ai::botany::TREATMENT
                        * crate::utility_ai::botany::SHELF_TREATMENTS as i32
                }
                _ => Units::whole(25),
            };
            let mut reading = legacy
                .iter()
                .position(|reading| reading.injury == name)
                .map(|index| legacy.remove(index))
                .unwrap_or_else(|| super::StockReading {
                    injury: name.into(),
                    remaining: supplies.map_or(Units::ZERO, |supplies| {
                        supplies.class_amount(department, class)
                    }),
                    level: supplies.map_or(super::StockLevel::Stocked, |supplies| {
                        supplies.class_reading(department, class)
                    }),
                    ..default()
                });
            reading.class = Some(class);
            reading.later = later;
            reading.room = room.get(&class).copied().unwrap_or_default();
            reading.capacity = capacity;
            reading.incoming = reserved.get(&class).copied().unwrap_or_default();
            if let Remedy::Stock(need) = class {
                reading.room = medical_stock::DOSE * (reading.room.raw() / medical_stock::DOSE.raw());
                reading.incoming += incoming
                    .and_then(|incoming| incoming.carried.get(&need))
                    .copied()
                    .unwrap_or_default();
            }
            reading
        })
        .collect()
}

pub(super) fn review_box<'a>(
    department: Department,
    bottles: impl IntoIterator<Item = (Entity, Option<&'a str>, &'a Solution)>,
    mut room: ShelfRoom,
    db: &ChemDb,
    generation: u64,
) -> (DonationReview, Vec<(Entity, Solution)>) {
    static SALT: std::sync::LazyLock<u64> = std::sync::LazyLock::new(rand::random);
    let mut hash = DefaultHasher::new();
    SALT.hash(&mut hash);
    generation.hash(&mut hash);
    department.hash(&mut hash);
    let mut review = DonationReview::default();
    let mut accepted = Vec::new();
    for (bottle, label, contents) in bottles {
        bottle.hash(&mut hash);
        label.hash(&mut hash);
        for (id, amount) in contents.iter() {
            id.hash(&mut hash);
            amount.raw().hash(&mut hash);
            contents.purity_of(id).to_bits().hash(&mut hash);
            contents.reagent_ph(id).to_bits().hash(&mut hash);
        }
        let total = contents.total_volume();
        let fit = fit_bottle(department, contents, label, total, &mut room, db);
        let take = fit.portion.total_volume();
        for (class, amount) in fit.stock {
            class.hash(&mut hash);
            amount.raw().hash(&mut hash);
        }
        take.raw().hash(&mut hash);
        if take.is_positive() {
            accepted.push((bottle, fit.portion));
        }
        review.bottles.push(BottleReview {
            bottle,
            take,
            keep: total - take,
            problem: fit.problem,
        });
    }
    review.revision = hash.finish();
    (review, accepted)
}

pub(crate) fn publish_reviews(
    mut commands: Commands,
    db: Option<Res<ChemDb>>,
    intakes: Res<AidIntakes>,
    shelves: (
        Option<Res<DepartmentSupplies>>,
        Option<Res<BotanyWorkState>>,
        Option<Res<medical_stock::MedicalIncoming>>,
    ),
    boxes: Query<(
        Entity,
        &IntakeDepartment,
        Option<&DonationReview>,
        Has<DonationSealed>,
    )>,
    stored: Query<(Entity, &Stored)>,
    positions: Query<&DonationSlot>,
    bottles: Query<(&Container, Option<&Label>)>,
) {
    let Some(db) = db else { return };
    let (supplies, botany, incoming) = shelves;
    for (entity, department, existing, sealed) in &boxes {
        let domain = JobDomain::from_department(department.0);
        let slots = donation_slots(entity, &stored, &positions);
        for (index, item) in slots.iter().enumerate() {
            if let Some(item) = *item {
                let position = DonationSlot(index as u8);
                if positions.get(item).ok() != Some(&position) {
                    commands.entity(item).insert(position);
                }
            }
        }
        if sealed {
            let revision = intakes
                .on_counter(domain)
                .find_map(|batch| batch.source.map(|source| source.review));
            if let Some(revision) = revision {
                let review = DonationReview {
                    revision,
                    pending: true,
                    bottles: Vec::new(),
                };
                if existing != Some(&review) {
                    commands.entity(entity).insert(review);
                }
            }
            continue;
        }
        if slots.iter().all(Option::is_none) {
            if existing.is_some_and(|review| review.pending || !review.bottles.is_empty()) {
                commands.entity(entity).insert(DonationReview::default());
            }
            continue;
        }
        let room = shelf_room(
            department.0,
            &intakes,
            incoming.as_deref(),
            supplies.as_deref(),
            botany.as_deref(),
            true,
            &db,
        );
        let (review, _) = review_box(
            department.0,
            slots.into_iter().flatten().filter_map(|item| {
                let (container, label) = bottles.get(item).ok()?;
                Some((
                    item,
                    label.map(|label| label.0.as_str()),
                    &container.solution,
                ))
            }),
            room,
            &db,
            intakes.revisions.get(&domain).copied().unwrap_or_default(),
        );
        if existing != Some(&review) {
            commands.entity(entity).insert(review);
        }
    }
}
