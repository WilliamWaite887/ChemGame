//! Voluntary player aid: offering a real container to a real department.
//!
//! This is not a second delivery economy. An order is a request the station
//! made and will pay for; aid is something the player decided to do unasked,
//! and the station's response to it is the whole point. Nothing here awards
//! research, closes an order, or assumes success at handoff time.
//!
//! Three separations carry the design and each has a test that fails when it
//! is removed:
//!
//! 1. **Claim versus content.** [`AidBatch`] stores the player's `claimed_label`
//!    and the real [`chem_sim::Solution`] side by side and never reconciles
//!    them. Staff read the claim; bodies and processes get the contents. A
//!    trusted player can talk a strained department into accepting something
//!    dangerous, and trust still does not change the chemistry.
//! 2. **Aid versus deal.** A batch in a department intake can never satisfy an
//!    illicit request or enter private illicit custody. Those move only through
//!    an embodied deal handoff — see [`super::deals`].
//! 3. **Handoff versus outcome.** Offering only produces `AwaitingAssessment`.
//!    Standing, suspicion, and campaign consequences are applied once, at the
//!    point of *observed outcome*, and [`AidBatch::consequences_applied`] is
//!    what stops a long-lived batch from paying out twice.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use super::jobs::JobDomain;
use super::public::{DepartmentCondition, PublicDepartmentStatus};

mod handoff;
#[cfg(test)]
pub(crate) use handoff::publish_reviews as publish_donation_reviews;
#[cfg(test)]
pub(crate) use handoff::BottleReview;
pub(crate) use handoff::{DonationLever, DonationReview};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DonationSource {
    sample: u64,
    review: u64,
}

/// Where a batch is in the department's handling of it.
///
/// Terminal states (`Used`, `Disposed`, `Returned`) are kept rather than
/// removed so the Crew menu can show "outcome observed" and so a late-arriving
/// consequence cannot resurrect a batch that is already gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AidState {
    AwaitingAssessment,
    Accepted,
    Stored,
    ReservedForUse,
    Used,
    Rejected,
    Returned,
    Quarantined,
    Disposed,
}

impl AidState {
    /// A batch nobody can act on any further.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            AidState::Used | AidState::Returned | AidState::Disposed
        )
    }

    /// What the player is told. Deliberately coarse: `Quarantined` is visible
    /// because the department physically set the container aside, but *why*
    /// they were suspicious is not published.
    pub fn label(self) -> &'static str {
        match self {
            AidState::AwaitingAssessment => "Awaiting assessment",
            AidState::Accepted => "Accepted",
            AidState::Stored => "Stored",
            AidState::ReservedForUse => "In use",
            AidState::Used => "Used",
            AidState::Rejected => "Rejected",
            AidState::Returned => "Returned",
            AidState::Quarantined => "Quarantined",
            AidState::Disposed => "Disposed",
        }
    }
}

/// Why a department refused a batch.
///
/// Recorded on the authority so Security can later ask a coherent question.
/// Only the fact of rejection reaches the player, not the reason — an
/// antagonist who learns exactly which tell gave them away can dodge it next
/// time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AidRefusal {
    /// The container arrived with nothing usable in it.
    Empty,
    /// The department has no process or patient this could serve.
    NoUse,
    /// The claim and the container disagree in a way staff could see.
    LabelMismatch,
    /// Known-contraband contents. Donating it does not legitimize it.
    Contraband,
    /// The player is not trusted enough for an unlabelled offer.
    Untrusted,
}

/// Who gave what, when, and where. Stable for the life of the batch so a
/// consequence landing three shifts later still names the right player.
#[derive(Clone, Debug, PartialEq)]
pub struct AidProvenance {
    pub contributor: Entity,
    pub claimed_label: Option<String>,
    pub offered_at: f32,
    pub domain: JobDomain,
}

/// One voluntary contribution, authority-only.
///
/// The `Solution` lives here rather than on a container entity because the
/// container is removed from the world at handoff — the department took it.
#[derive(Clone, Debug)]
pub struct AidBatch {
    pub id: AidBatchId,
    pub provenance: AidProvenance,
    /// What is actually in it. Never derived from, and never reconciled with,
    /// `provenance.claimed_label`.
    pub contents: chem_sim::Solution,
    pub state: AidState,
    pub refusal: Option<AidRefusal>,
    /// Set once, when an outcome is observed and paid out. Guards against a
    /// second payout from a repeated or replayed observation.
    pub consequences_applied: bool,
    /// Validated at intake. Proportional dose draws preserve measured purity.
    pub verified: Option<crate::analysis_reports::AnalysisReport>,
    pub contributor_account: Option<crate::net::AccountId>,
    /// The amount actually shelved, before a medic can draw from it. This
    /// authority-local receipt is only needed during the live session.
    pub(crate) single_reagent_shelved: Option<(chem_sim::ReagentId, chem_sim::Units)>,
    /// A sealed player bottle still in the intake. Its contents remain in
    /// the physical bottle until the worker commits this reserved portion.
    source: Option<DonationSource>,
    /// Groups bottles from the same tray submission during settlement.
    collected_submission: Option<u64>,
    guarded: bool,
}

impl AidBatch {
    /// A player's donation still in the box, waiting for a medic. Stock a
    /// medic carried over for a paid order is not one: it was settled at the
    /// counter, so it never holds the box shut.
    fn awaiting_collection(&self) -> bool {
        self.state == AidState::AwaitingAssessment && !self.consequences_applied
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AidBatchId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidError {
    UnknownBatch,
    /// The transition is not legal from the batch's current state.
    NotInState,
    /// A terminal batch cannot be acted on again.
    AlreadyFinished,
    /// Nothing usable was offered.
    Empty,
    /// This outcome has already paid out.
    AlreadyPaid,
}

/// Every department's intake, authority-only.
///
/// An intake holds every batch of a donation at once: a chemist sends up to
/// [`crate::machines::DONATION_BOX_CAPACITY`] bottles together and one staff
/// visit judges all of them. The box stays shut until that visit (see
/// `seal_donation_boxes`). The same-frame double-offer guard lives in
/// `handle_aid_offers`.
#[derive(Resource, Default)]
pub struct AidIntakes {
    batches: std::collections::HashMap<AidBatchId, AidBatch>,
    /// The batches sitting in each department's intake, oldest first.
    occupied: std::collections::HashMap<JobDomain, Vec<AidBatchId>>,
    next_id: u64,
    feedback: std::collections::HashMap<JobDomain, String>,
    revisions: std::collections::HashMap<JobDomain, u64>,
}

impl AidIntakes {
    /// Accepts a physical offer into a department intake, beside anything
    /// already waiting there.
    pub fn offer(
        &mut self,
        domain: JobDomain,
        provenance: AidProvenance,
        contents: chem_sim::Solution,
    ) -> Result<AidBatchId, AidError> {
        if contents.total_volume() <= chem_sim::Units::ZERO {
            return Err(AidError::Empty);
        }
        self.feedback.remove(&domain);
        self.next_id += 1;
        let id = AidBatchId(self.next_id);
        self.batches.insert(
            id,
            AidBatch {
                id,
                provenance,
                contents,
                state: AidState::AwaitingAssessment,
                refusal: None,
                consequences_applied: false,
                verified: None,
                contributor_account: None,
                single_reagent_shelved: None,
                source: None,
                collected_submission: None,
                guarded: false,
            },
        );
        self.occupied.entry(domain).or_default().push(id);
        Ok(id)
    }

    pub fn note_evidence(
        &mut self,
        id: AidBatchId,
        report: Option<&crate::analysis_reports::AnalysisReport>,
        account: Option<crate::net::AccountId>,
        db: &crate::chem_data::ChemDb,
    ) {
        if let Some(batch) = self.batches.get_mut(&id) {
            batch.verified = report
                .filter(|r| {
                    r.matches(&batch.contents, db) || r.certifies_remaining(&batch.contents, db)
                })
                .cloned();
            batch.contributor_account = account;
        }
    }

    /// Stock orders paid at the counter cannot also pay the donation reward.
    pub fn mark_ordered(&mut self, id: AidBatchId) {
        if let Some(batch) = self.batches.get_mut(&id) {
            batch.consequences_applied = true;
        }
    }

    pub fn feedback(&mut self, domain: JobDomain, message: &str) {
        self.feedback.insert(domain, message.to_string());
    }

    fn cancel_donation(&mut self, domain: JobDomain, review: u64) -> bool {
        let Some(ids) = self.occupied.get_mut(&domain) else {
            return false;
        };
        let mut cancelled = false;
        ids.retain(|id| {
            let waiting = self.batches.get(id).is_some_and(|batch| {
                batch.awaiting_collection()
                    && batch.source.is_some_and(|source| source.review == review)
            });
            if waiting {
                self.batches.remove(id);
                cancelled = true;
            }
            !waiting
        });
        if cancelled {
            self.revisions.insert(domain, rand::random());
            self.feedback(domain, "Submission cancelled. Retrieve bottles from the tray.");
        }
        cancelled
    }

    pub fn get(&self, id: AidBatchId) -> Option<&AidBatch> {
        self.batches.get(&id)
    }

    /// Every batch this shift has seen, settled or not.
    ///
    /// Iteration order is unspecified — callers that apply consequences must
    /// be order-independent, which the once-only `claim_payout` guarantees.
    pub fn iter(&self) -> impl Iterator<Item = &AidBatch> {
        self.batches.values()
    }

    /// The oldest batch still in a department's intake.
    pub fn in_intake(&self, domain: JobDomain) -> Option<&AidBatch> {
        self.on_counter(domain).next()
    }

    pub(crate) fn incoming_for(
        &self,
        department: crate::orders::Department,
        class: crate::orders::Remedy,
        since: f32,
        db: &crate::chem_data::ChemDb,
    ) -> chem_sim::Units {
        self.on_counter(JobDomain::from_department(department))
            .filter(|batch| {
                (batch.awaiting_collection()
                    || (batch.state == AidState::Accepted
                        && batch.guarded
                        && !batch.consequences_applied))
                    && batch.provenance.offered_at >= since
            })
            .flat_map(|batch| {
                handoff::contributions(
                    department,
                    &batch.contents,
                    batch.provenance.claimed_label.as_deref(),
                    db,
                )
            })
            .filter(|(category, _)| *category == class)
            .map(|(_, amount)| amount)
            .sum()
    }

    pub(crate) fn receive_ordered_medicine(
        &mut self,
        provenance: AidProvenance,
        bottle: &mut chem_sim::Solution,
        db: &crate::chem_data::ChemDb,
    ) -> Option<AidBatchId> {
        use crate::orders::Department;
        use crate::orders::Remedy;
        let room = handoff::shelf_room(Department::Medical, self, None, None, None, true, db);
        let label = provenance.claimed_label.as_deref()?;
        let amount = treated_classes(db, label)
            .iter()
            .map(|&index| {
                let class = Remedy::Stock(super::medical_stock::CLASSES[index].0);
                room.get(&class).copied().unwrap_or_default()
            })
            .max()?
            .min(bottle.total_volume());
        if !amount.is_positive() {
            return None;
        }
        let contents = bottle.split(amount);
        self.offer(JobDomain::Medical, provenance, contents).ok()
    }

    /// Whether a sent donation is still waiting for staff to collect it.
    pub fn awaiting_collection(&self, domain: JobDomain) -> bool {
        self.on_counter(domain).any(AidBatch::awaiting_collection)
    }

    /// Every batch still in a department's intake, oldest first.
    pub fn on_counter(&self, domain: JobDomain) -> impl Iterator<Item = &AidBatch> {
        self.occupied
            .get(&domain)
            .into_iter()
            .flatten()
            .filter_map(|id| self.batches.get(id))
    }

    /// Records a department's assessment verdict.
    ///
    /// Only legal from `AwaitingAssessment`, so a second worker arriving at an
    /// already-judged batch cannot overturn the first verdict.
    pub fn assess(
        &mut self,
        id: AidBatchId,
        verdict: Result<(), AidRefusal>,
    ) -> Result<AidState, AidError> {
        let batch = self.batches.get_mut(&id).ok_or(AidError::UnknownBatch)?;
        if batch.state != AidState::AwaitingAssessment {
            return Err(AidError::NotInState);
        }
        batch.state = match verdict {
            Ok(()) => AidState::Accepted,
            Err(refusal) => {
                batch.refusal = Some(refusal);
                match refusal {
                    // Contraband is set aside for Security rather than handed
                    // back — returning it would put it straight back into the
                    // player's pocket with no record.
                    AidRefusal::Contraband => AidState::Quarantined,
                    _ => AidState::Rejected,
                }
            }
        };
        Ok(batch.state)
    }

    /// Moves an accepted batch through storage and reservation into use.
    pub fn advance(&mut self, id: AidBatchId, next: AidState) -> Result<(), AidError> {
        let batch = self.batches.get_mut(&id).ok_or(AidError::UnknownBatch)?;
        if batch.state.is_terminal() {
            return Err(AidError::AlreadyFinished);
        }
        let legal = matches!(
            (batch.state, next),
            (AidState::Accepted, AidState::Stored)
                | (AidState::Stored, AidState::ReservedForUse)
                // A shelved bottle that failed a patient is thrown out, so the
                // next medic does not reach for the same bad stock.
                | (AidState::Stored, AidState::Disposed)
                | (AidState::ReservedForUse, AidState::Used)
                | (AidState::Rejected, AidState::Returned)
                | (AidState::Rejected, AidState::Disposed)
                | (AidState::Quarantined, AidState::Disposed)
                // Inspection can clear a quarantine, which is what makes a
                // Security hold recoverable rather than a silent confiscation.
                | (AidState::Quarantined, AidState::Accepted)
        );
        if !legal {
            return Err(AidError::NotInState);
        }
        batch.state = next;
        Ok(())
    }

    /// Takes the batch's real contents for a body or a process, exactly once.
    ///
    /// Draining is what makes a container un-reusable: the second caller finds
    /// an empty solution, so the same donation cannot treat two patients.
    pub fn take_contents(&mut self, id: AidBatchId) -> Result<chem_sim::Solution, AidError> {
        let batch = self.batches.get_mut(&id).ok_or(AidError::UnknownBatch)?;
        if batch.state != AidState::ReservedForUse {
            return Err(AidError::NotInState);
        }
        Ok(std::mem::replace(
            &mut batch.contents,
            chem_sim::Solution::unbounded(),
        ))
    }

    /// Draws one dose off a shelved batch, leaving the rest on the shelf.
    ///
    /// The shelf's counterpart to [`Self::take_contents`]. A 30u bottle is
    /// several patients' worth, and draining it into the first one would make
    /// stocking Medical pointless. Split rather than taken, so the dose keeps
    /// the batch's real composition — contaminants included — and a bad bottle
    /// harms every patient it is used on, not just the first.
    ///
    /// The batch becomes `Used` once nothing is left, which is also what drops
    /// it out of the save.
    pub fn take_dose(
        &mut self,
        id: AidBatchId,
        amount: chem_sim::Units,
    ) -> Result<chem_sim::Solution, AidError> {
        let batch = self.batches.get_mut(&id).ok_or(AidError::UnknownBatch)?;
        if batch.state != AidState::Stored {
            return Err(AidError::NotInState);
        }
        if batch.contents.is_empty() {
            return Err(AidError::Empty);
        }
        let dose = batch.contents.split(amount);
        if batch.contents.is_empty() {
            batch.state = AidState::Used;
        }
        Ok(dose)
    }

    /// Shelves every accepted batch whose consequences have been paid, and
    /// frees its department's intake for the next offer.
    ///
    /// Without this nothing in the game ever moved a batch past `Accepted`, so
    /// the first donation a department took sat in its intake for the rest of
    /// the career. You could help Medical exactly once.
    ///
    /// Waits for `consequences_applied` so the payout — which reads the
    /// `Accepted` state — is never skipped by shelving in the same frame.
    pub fn shelve_settled(&mut self) -> usize {
        let settled: Vec<_> = self
            .batches
            .values()
            .filter(|batch| batch.state == AidState::Accepted && batch.consequences_applied)
            .map(|batch| (batch.id, batch.provenance.domain))
            .collect();
        for (id, domain) in &settled {
            // Medical shelves the bottle, unless none of it fitted. Everyone
            // else poured it into their tank or kit when it was paid for.
            let batch = self.batches.get_mut(id).expect("settled batch exists");
            batch.state = match (*domain, batch.contents.is_empty()) {
                (JobDomain::Medical, false) => {
                    if batch.contents.len() == 1 {
                        batch.single_reagent_shelved = batch.contents.iter().next();
                    }
                    AidState::Stored
                }
                (JobDomain::Medical, true) => AidState::Disposed,
                _ => AidState::Used,
            };
        }
        // A batch leaves the intake once it has been judged and paid for,
        // whatever the verdict: rejected and confiscated ones included, or the
        // first refusal would sit in the intake for the rest of the career.
        let batches = &self.batches;
        for ids in self.occupied.values_mut() {
            ids.retain(|id| {
                batches.get(id).is_some_and(|batch| {
                    batch.state == AidState::AwaitingAssessment || !batch.consequences_applied
                })
            });
        }
        self.occupied.retain(|_, ids| !ids.is_empty());
        settled.len()
    }

    /// Every batch on a department's shelf, oldest first.
    pub fn shelf(&self, domain: JobDomain) -> impl Iterator<Item = &AidBatch> {
        let mut shelved: Vec<&AidBatch> = self
            .batches
            .values()
            .filter(|batch| batch.provenance.domain == domain && batch.state == AidState::Stored)
            .collect();
        shelved.sort_by(|a, b| {
            a.provenance
                .offered_at
                .total_cmp(&b.provenance.offered_at)
                .then(a.id.cmp(&b.id))
        });
        shelved.into_iter()
    }

    /// The newest batch a department has handled, whatever became of it.
    fn latest(&self, domain: JobDomain) -> Option<&AidBatch> {
        self.batches
            .values()
            .filter(|batch| batch.provenance.domain == domain)
            .max_by(|a, b| {
                a.provenance
                    .offered_at
                    .total_cmp(&b.provenance.offered_at)
                    .then(a.id.cmp(&b.id))
            })
    }

    /// Claims the one-time right to apply this batch's consequences.
    ///
    /// Returns `AlreadyPaid` on every call after the first, which is what stops
    /// a repeated observation from paying standing twice.
    pub fn claim_payout(&mut self, id: AidBatchId) -> Result<(), AidError> {
        let batch = self.batches.get_mut(&id).ok_or(AidError::UnknownBatch)?;
        if batch.consequences_applied {
            return Err(AidError::AlreadyPaid);
        }
        batch.consequences_applied = true;
        Ok(())
    }

    /// Takes the oldest finished batch out of a department's intake.
    pub fn clear_intake(&mut self, domain: JobDomain) -> Option<AidBatchId> {
        let ids = self.occupied.get_mut(&domain)?;
        let at = ids.iter().position(|id| {
            self.batches
                .get(id)
                .is_some_and(|batch| batch.state.is_terminal() || batch.state == AidState::Stored)
        })?;
        Some(ids.remove(at))
    }

    pub fn len(&self) -> usize {
        self.batches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
}

/// One donated batch as it is written to a save.
///
/// The contributor entity is deliberately *not* saved: player entities do not
/// survive a reload, and a stale id would attribute a consequence to whoever
/// happened to reuse it. What matters across sessions is that the department
/// holds a real batch with a real claim on it, so the standing it eventually
/// pays lands on the department rather than on a specific body.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AidRecord {
    pub domain: JobDomain,
    pub contents: chem_sim::Solution,
    pub state: AidState,
    #[serde(default)]
    pub claimed_label: Option<String>,
    #[serde(default)]
    pub refusal: Option<AidRefusal>,
    #[serde(default)]
    pub offered_at: f32,
    /// Whether this batch's consequences were already applied. Without it a
    /// reload would re-pay every settled donation still on the counter.
    #[serde(default)]
    pub consequences_applied: bool,
    #[serde(default)]
    pub verified: Option<crate::analysis_reports::AnalysisReport>,
    #[serde(default)]
    pub contributor_account: Option<crate::net::AccountId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source: Option<DonationSource>,
    #[serde(default)]
    pub(crate) guarded: bool,
}

impl AidIntakes {
    /// The batches worth writing to a save.
    ///
    /// Terminal batches are skipped: a used, returned, or disposed-of donation
    /// is finished, and restoring it would put a container back on a counter
    /// that the department has already dealt with. Same reasoning as
    /// `IllicitCustody::snapshot` skipping confiscated stock.
    pub fn snapshot(&self) -> Vec<AidRecord> {
        let mut batches: Vec<_> = self
            .batches
            .values()
            .filter(|batch| !batch.state.is_terminal())
            .collect();
        // IDs break ties between bottles in the same tray on a reload.
        batches.sort_by(|a, b| {
            a.provenance.offered_at.total_cmp(&b.provenance.offered_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        batches.into_iter()
            .map(|batch| AidRecord {
                domain: batch.provenance.domain,
                contents: batch.contents.clone(),
                state: batch.state,
                claimed_label: batch.provenance.claimed_label.clone(),
                refusal: batch.refusal,
                offered_at: batch.provenance.offered_at,
                consequences_applied: batch.consequences_applied,
                verified: batch.verified.clone(),
                contributor_account: batch.contributor_account,
                source: batch.source,
                guarded: batch.guarded,
            })
            .collect()
    }

    /// Rebuilds the intakes from a save, replacing whatever is there.
    ///
    /// Replaces rather than appends, so loading twice cannot double a
    /// department's stock — the same trap `IllicitCustody::restore` avoids.
    pub fn restore(&mut self, records: &[AidRecord], contributor: Entity) -> usize {
        *self = AidIntakes::default();
        for record in records {
            let on_shelf = record.state == AidState::Stored
                || (record.domain == JobDomain::Medical
                    && record.state == AidState::Quarantined
                    && record.consequences_applied);
            self.next_id += 1;
            let id = AidBatchId(self.next_id);
            self.batches.insert(
                id,
                AidBatch {
                    id,
                    provenance: AidProvenance {
                        contributor,
                        claimed_label: record.claimed_label.clone(),
                        offered_at: record.offered_at,
                        domain: record.domain,
                    },
                    contents: record.contents.clone(),
                    state: record.state,
                    refusal: record.refusal,
                    consequences_applied: record.consequences_applied,
                    verified: record.verified.clone(),
                    contributor_account: record.contributor_account,
                    single_reagent_shelved: None,
                    source: record.source,
                    collected_submission: None,
                    guarded: record.guarded,
                },
            );
            if !on_shelf {
                self.occupied.entry(record.domain).or_default().push(id);
            }
        }
        self.batches.len()
    }

    pub(crate) fn restart_collection_grace(&mut self, now: f32) {
        for batch in self.batches.values_mut().filter(|batch| batch.awaiting_collection()) {
            batch.provenance.offered_at = now;
        }
    }
}

/// The replicated summary of one department's intake.
///
/// Carries the *claim*, never the contents. A hidden poison reads as "accepted"
/// here until a body, an inspection, or a credible report says otherwise —
/// which is the design, not an oversight.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PublicAidStatus {
    pub department: crate::orders::Department,
    pub state: Option<AidState>,
    pub claimed_label: Option<String>,
    /// How ready the department's shelf is for each class it treats from
    /// stock: Medical's injuries, Botany's pests and rot. Empty for
    /// departments that keep no treatment shelf.
    ///
    /// Medical's is counted from **labels**, exactly as staff choose stock —
    /// never from contents, or the menu would tell a client which bottle is
    /// really water. Botany pours its bottles out, so it counts what did the
    /// job.
    #[serde(default)]
    pub stock: Vec<StockReading>,
    #[serde(default)]
    pub notice: Option<String>,
}

/// How many doses a shelf holds for one kind of injury, as staff would count
/// them by reading the labels.
/// Ordered worst first, so `now < was` reads as "got worse".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StockLevel {
    Out,
    Low,
    #[default]
    Stocked,
}

impl StockLevel {
    /// One dose left is "low": the next casualty empties it.
    pub fn from_doses(doses: u32) -> Self {
        match doses {
            0 => StockLevel::Out,
            1 => StockLevel::Low,
            _ => StockLevel::Stocked,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StockLevel::Out => "out",
            StockLevel::Low => "low",
            StockLevel::Stocked => "stocked",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StockReading {
    pub injury: String,
    pub level: StockLevel,
    #[serde(default)]
    pub class: Option<crate::orders::Remedy>,
    #[serde(default)]
    pub capacity: chem_sim::Units,
    #[serde(default)]
    pub room: chem_sim::Units,
    #[serde(default)]
    pub later: bool,
    /// Draws available according to the bottle labels, not their chemistry.
    #[serde(default)]
    pub doses: u32,
    #[serde(default)]
    pub remaining: chem_sim::Units,
    #[serde(default)]
    pub partial: chem_sim::Units,
    #[serde(default)]
    pub incoming: chem_sim::Units,
    #[serde(default)]
    pub shared: bool,
}

/// Shared Storage remains ordinary storage; Medical contributions are explicit.
pub(crate) const SHARED_LOCKER_ID: &str = "locker.shared";

/// The authored intake spot for one department, by [`super::jobs::UtilitySpots`] id.
///
/// One per department. Named rather than derived so a map can move an intake
/// without a code change, and so a department with no authored intake simply
/// cannot receive aid rather than defaulting to somewhere arbitrary.
pub fn intake_spot(domain: JobDomain) -> &'static str {
    match domain {
        JobDomain::Medical => "medical.aid_intake",
        JobDomain::Security => "security.aid_intake",
        JobDomain::Engineering => "engineering.aid_intake",
        JobDomain::Cargo => "cargo.aid_intake",
        JobDomain::Service => "service.aid_intake",
        JobDomain::Botany => "botany.aid_intake",
        JobDomain::Bridge => "bridge.aid_intake",
    }
}

/// A player sending what is loaded in a department's supply intake.
///
/// Names the department rather than a container: the authority sends what is
/// actually stored in that department's box, and only to a player within
/// reach of it, so a forged message cannot donate someone else's beaker from
/// across the station. This is its own message rather than a
/// reuse of `InteractRequested` precisely so one keypress cannot both deliver
/// an order and donate the same container — see
/// `an_aid_offer_is_not_a_delivery`.
#[derive(Message, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct OfferAidRequested {
    pub turn: u64,
    pub department: crate::orders::Department,
    pub review: u64,
    pub cancel: bool,
}

/// Announced when a batch actually lands in an intake.
///
/// Carries only what a *witness* could have registered: who did it and where.
/// Deliberately not the batch id or its department — those are authority
/// bookkeeping, and a message that carried them would invite a consumer that
/// reacts to a donation it never saw. Anything needing the batch itself reads
/// [`AidIntakes`] directly, which is authority-only by construction.
#[derive(Message, Clone, Copy, Debug)]
pub struct AidOffered {
    pub contributor: Entity,
    pub at: Vec3,
}

/// Validates and commits one player handoff.
///
/// Every gate here exists because skipping it produces a specific exploit:
/// without the reach check a player donates from across the station, without
/// the held check they donate a container they are not carrying, and without
/// despawning the container they keep it.
#[allow(clippy::too_many_arguments)]
#[derive(bevy::ecs::system::SystemParam)]
struct AidOfferContext<'w, 's> {
    db: Option<Res<'w, crate::chem_data::ChemDb>>,
    evidence: Query<
        'w,
        's,
        (
            &'static crate::analysis_reports::ClippedReport,
            &'static crate::analysis_reports::SampleId,
        ),
    >,
    accounts: Query<'w, 's, &'static crate::player::PlayerAccount>,
    machines: Query<
        'w,
        's,
        (
            Entity,
            &'static crate::machines::IntakeDepartment,
            &'static Transform,
            Option<&'static crate::machines::Machine>,
        ),
    >,
    stored: Query<'w, 's, (Entity, &'static crate::containers::Stored)>,
    donation_slots: Query<'w, 's, &'static crate::machines::DonationSlot>,
    samples: Query<'w, 's, &'static crate::analysis_reports::SampleId>,
    supplies: Option<Res<'w, super::supply::DepartmentSupplies>>,
    incoming: Option<Res<'w, super::medical_stock::MedicalIncoming>>,
    botany: Option<Res<'w, super::botany::BotanyWorkState>>,
    physical: Query<
        'w,
        's,
        (
            &'static crate::body::Body,
            Option<&'static crate::body::Bloodstream>,
        ),
    >,
    levers: Query<'w, 's, (&'static mut handoff::DonationLever, &'static Transform)>,
    sounds: Option<ResMut<'w, Messages<crate::audio::EmitWorldSfx>>>,
}

#[allow(clippy::too_many_arguments)]
fn handle_aid_offers(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<OfferAidRequested>>,
    // Optional so a headless app without interaction still sends boxes.
    mut pulls: Option<MessageReader<FromClient<crate::interaction::InteractRequested>>>,
    mut intakes: ResMut<AidIntakes>,
    mut offered: MessageWriter<AidOffered>,
    spots: Res<super::jobs::UtilitySpots>,
    time: Res<Time>,
    chemists: Query<(Entity, &crate::player::Chemist)>,
    positions: Query<&Transform>,
    containers: Query<&crate::containers::Container>,
    labels: Query<&crate::labels::Label>,
    context: AidOfferContext,
) {
    let AidOfferContext {
        db,
        evidence,
        accounts,
        machines,
        stored,
        donation_slots,
        samples,
        supplies,
        incoming,
        botany,
        physical,
        mut levers,
        mut sounds,
    } = context;
    let Some(db) = db.as_deref() else { return };
    let able = |client| {
        crate::machines::chemist_entity(&chemists, client).filter(|player| {
            !physical.get(*player).is_ok_and(|(body, blood)| {
                body.0.collapsed || blood.is_some_and(|blood| blood.0.incapacitated())
            })
        })
    };
    // Each box to send: who sent it, and the review the sender saw. The lever
    // sends without one: the chemist judged the bottles as they dropped them in.
    let mut sends = Vec::new();
    for request in pulls.iter_mut().flat_map(|pulls| pulls.read()) {
        let Ok((mut lever, lever_at)) = levers.get_mut(request.target) else {
            continue;
        };
        let Some(player) = able(request.client_id) else {
            continue;
        };
        let in_reach = positions.get(player).is_ok_and(|at| {
            crate::interaction::authority_target_in_reach(
                at.translation,
                lever_at.translation,
                crate::interaction::REACH,
            )
        });
        if !in_reach {
            continue;
        }
        lever.pulls = lever.pulls.wrapping_add(1);
        crate::audio::emit_world_sfx(
            &mut sounds,
            crate::audio::Sfx::LeverStart,
            lever_at.translation,
        );
        sends.extend(machines.iter().map(|(_, owner, ..)| (player, owner.0, None)));
    }
    for request in requests.read() {
        let Some(player) = able(request.client_id) else {
            continue;
        };
        let department = request.department;
        let domain = JobDomain::from_department(department);
        let Some((_, _, intake_at, machine)) =
            machines.iter().find(|(_, owner, ..)| owner.0 == department)
        else {
            continue;
        };
        let operating =
            machine.is_some_and(|machine| machine.operator_turn(player) == Some(request.turn));
        let fixture = cfg!(test)
            && request.turn == 0
            && machine.is_none_or(|machine| machine.access.turn() == 0);
        if !operating && !fixture {
            continue;
        }
        let Ok(at) = positions.get(player).map(|at| at.translation) else {
            continue;
        };
        if !crate::interaction::authority_target_in_reach(
            at,
            intake_at.translation,
            crate::interaction::REACH,
        ) || !crate::mailbox::on_chemist_side(intake_at, at)
        {
            intakes.feedback(
                domain,
                &format!(
                    "Move closer to the {}.",
                    crate::machines::intake_label(department)
                ),
            );
            continue;
        }
        if request.cancel {
            intakes.cancel_donation(domain, request.review);
            continue;
        }
        sends.push((player, department, Some(request.review)));
    }
    for (player, department, seen) in sends {
        let domain = JobDomain::from_department(department);
        let Some(spot) = spots.get(intake_spot(domain)) else {
            continue;
        };
        let Some((intake, ..)) = machines.iter().find(|(_, owner, ..)| owner.0 == department)
        else {
            continue;
        };
        if intakes.awaiting_collection(domain) {
            continue;
        }
        let room = handoff::shelf_room(
            department,
            &intakes,
            incoming.as_deref(),
            supplies.as_deref(),
            botany.as_deref(),
            true,
            db,
        );
        let (review, accepted) = handoff::review_box(
            department,
            crate::machines::donation_slots(intake, &stored, &donation_slots)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    Some((
                        item,
                        labels.get(item).ok().map(|label| label.0.as_str()),
                        &containers.get(item).ok()?.solution,
                    ))
                }),
            room,
            db,
            intakes.revisions.get(&domain).copied().unwrap_or_default(),
        );
        if seen.is_some_and(|seen| seen != review.revision) {
            intakes.feedback(domain, "Capacity or contents changed. Review updated quantities.");
            continue;
        }
        // The lever passes every box; an empty one has nothing to say.
        if seen.is_none() && review.bottles.is_empty() {
            continue;
        }
        if accepted.is_empty() {
            let reason = review
                .bottles
                .iter()
                .find_map(|bottle| bottle.problem.as_deref())
                .unwrap_or("No stock available for submission.");
            intakes.feedback(domain, reason);
            continue;
        }
        intakes.revisions.insert(domain, rand::random());
        for (container, contents) in accepted {
            let claim = labels.get(container).ok().map(|label| label.0.clone());
            let provenance = AidProvenance {
                contributor: player,
                claimed_label: claim,
                offered_at: time.elapsed_secs(),
                domain,
            };
            let Ok(id) = intakes.offer(domain, provenance, contents) else {
                continue;
            };
            let sample = samples.get(container).copied().unwrap_or_else(|_| {
                let sample = crate::analysis_reports::SampleId(rand::random());
                commands.entity(container).insert(sample);
                sample
            });
            if let Some(batch) = intakes.batches.get_mut(&id) {
                batch.source = Some(DonationSource {
                    sample: sample.0,
                    review: review.revision,
                });
                batch.guarded = true;
            }
            let report = evidence
                .get(container)
                .ok()
                .filter(|(report, sample)| report.0.sample == sample.0)
                .map(|(report, _)| &report.0);
            intakes.note_evidence(
                id,
                report,
                accounts.get(player).ok().map(|account| account.0),
                db,
            );
            offered.write(AidOffered {
                contributor: player,
                at: spot.at,
            });
        }
        let sent = intakes
            .on_counter(domain)
            .filter(|batch| batch.awaiting_collection())
            .map(|batch| batch.provenance.claimed_label.clone().unwrap_or_default())
            .collect();
        commands
            .entity(intake)
            .insert(crate::machines::DonationSealed(sent));
    }
}

fn donation_problem(
    department: crate::orders::Department,
    contents: &chem_sim::Solution,
    claim: Option<&str>,
    db: &crate::chem_data::ChemDb,
) -> Option<&'static str> {
    if contents.is_empty() {
        return Some("Empty bottle");
    }
    if chem_sim::is_reacting(contents, &db.reactions) {
        return Some("Reaction in progress");
    }
    if department == crate::orders::Department::Medical {
        let Some(claim) = claim.filter(|claim| !claim.trim().is_empty()) else {
            return Some("Treatment label required");
        };
        if treated_classes(db, claim).is_empty() {
            return Some("Label does not identify eligible medication");
        }
    }
    None
}

/// How long a store that ran out waits on a box sent to it before sending
/// someone to the window anyway: long enough for the furthest department to
/// walk to the Supply Dock.
/// ponytail: one figure for every department; tune from pickup times.
pub(crate) const COLLECTION_GRACE_SECONDS: f32 = 120.0;

/// How many complete doses of one class Medical's shelf holds before it turns
/// more away: one window restock's worth.
pub(crate) const MEDICAL_SHELF_DOSES: u32 = 6;

/// Working units a non-Medical stock class has room for: a treatment shelf
/// counts its own, a reserve its level. `None`: nothing to measure it by.
fn class_room(
    department: crate::orders::Department,
    class: crate::orders::Remedy,
    supplies: Option<&super::supply::DepartmentSupplies>,
    botany: Option<&super::botany::BotanyWorkState>,
) -> Option<chem_sim::Units> {
    if super::botany::SHELVES.contains(&class) {
        botany.map(|botany| botany.shelf_room(class))
    } else {
        supplies.map(|supplies| supplies.class_room(department, class))
    }
}

/// Which of Medical's classes a label treats, by index into `CLASSES`.
fn treated_classes(db: &crate::chem_data::ChemDb, label: &str) -> Vec<usize> {
    super::medical_stock::CLASSES
        .iter()
        .enumerate()
        .filter(|(_, (_, kind, ..))| super::medical::label_treats(db, label, *kind))
        .map(|(index, _)| index)
        .collect()
}

/// Space for each Medical class in `CLASSES` order. Partly used and incoming
/// bottles also occupy space. The donation fit rounds the result to doses.
fn medical_room(
    intakes: &AidIntakes,
    incoming: Option<&super::medical_stock::MedicalIncoming>,
    db: &crate::chem_data::ChemDb,
) -> Vec<chem_sim::Units> {
    let capacity = super::medical_stock::DOSE * MEDICAL_SHELF_DOSES as i32;
    let shelf = super::medical::shelf_readiness(intakes, db);
    super::medical_stock::CLASSES
        .iter()
        .map(|(need, _, class, _)| {
            let stocked = shelf
                .iter()
                .find(|reading| reading.injury == *class)
                .map_or(chem_sim::Units::ZERO, |reading| reading.remaining);
            let coming = incoming
                .and_then(|incoming| incoming.carried.get(need))
                .copied()
                .unwrap_or_default();
            (capacity - stocked - coming).clamp_non_negative()
        })
        .collect()
}

/// Fits a detached Medical batch from an old save to the roomiest class it
/// treats, as [`handoff::fit_bottle`] does for a fresh donation.
fn fit_on_shelf(
    batch: &mut AidBatch,
    room: &mut [chem_sim::Units],
    db: &crate::chem_data::ChemDb,
) -> chem_sim::Units {
    let treats = batch
        .provenance
        .claimed_label
        .as_deref()
        .map_or_else(Vec::new, |label| treated_classes(db, label));
    // Unlabelled, or no medicine the shelf counts: it takes no class's room.
    let Some(fits) = treats.iter().map(|&index| room[index]).max() else {
        return chem_sim::Units::ZERO;
    };
    let volume = batch.contents.total_volume();
    let poured = batch
        .contents
        .take((volume - fits.clamp_non_negative()).clamp_non_negative());
    for index in treats {
        room[index] = (room[index] - batch.contents.total_volume()).clamp_non_negative();
    }
    poured
}

/// Holds each department's box shut, listing what went in, from the moment a
/// donation is sent until that department's staff have collected and judged
/// it.
fn seal_donation_boxes(
    mut commands: Commands,
    intakes: Res<AidIntakes>,
    boxes: Query<(
        Entity,
        &crate::machines::IntakeDepartment,
        Option<&crate::machines::DonationSealed>,
    )>,
) {
    for (entity, department, sealed) in &boxes {
        let sent: Vec<String> = intakes
            .on_counter(JobDomain::from_department(department.0))
            .filter(|batch| batch.awaiting_collection())
            .map(|batch| batch.provenance.claimed_label.clone().unwrap_or_default())
            .collect();
        match sealed {
            Some(_) if sent.is_empty() => {
                commands
                    .entity(entity)
                    .remove::<crate::machines::DonationSealed>();
            }
            Some(sealed) if sealed.0 == sent => {}
            _ if sent.is_empty() => {}
            _ => {
                commands
                    .entity(entity)
                    .insert(crate::machines::DonationSealed(sent.clone()));
            }
        }
    }
}

/// The capability a department needs to judge a donation.
///
/// Assessment is a real skill, not a formality: a department with nobody who
/// holds this simply leaves the batch sitting in the intake, which is a visible
/// consequence rather than a silent acceptance.
///
/// `&'static str` rather than a formatted `String` because department rosters
/// declare their capabilities as `&'static [&str]` — a runtime-built name could
/// never be added to one, so nobody would ever be qualified.
pub const fn assessment_capability(domain: JobDomain) -> &'static str {
    match domain {
        JobDomain::Medical => "medical.assess_aid",
        JobDomain::Security => "security.assess_aid",
        JobDomain::Engineering => "engineering.assess_aid",
        JobDomain::Cargo => "cargo.assess_aid",
        JobDomain::Service => "service.assess_aid",
        JobDomain::Botany => "botany.assess_aid",
        JobDomain::Bridge => "bridge.assess_aid",
    }
}

fn domain_key(domain: JobDomain) -> &'static str {
    match domain {
        JobDomain::Medical => "medical",
        JobDomain::Security => "security",
        JobDomain::Engineering => "engineering",
        JobDomain::Cargo => "cargo",
        JobDomain::Service => "service",
        JobDomain::Botany => "botany",
        JobDomain::Bridge => "bridge",
    }
}

/// Department standing at or below this reads as "I do not take unmarked
/// chemicals from this person". Above it, an unlabelled offer is merely odd.
const TRUSTED_ENOUGH_FOR_UNLABELLED: i32 = 5;

/// Pressure at or above this makes a department take a chance it otherwise
/// would not. This is the lever the whole system turns on: a strained
/// department is the one that accepts something it should have refused.
const PRESSURE_OVERRIDES_CAUTION: DepartmentCondition = DepartmentCondition::Strained;

/// What one department decides about one donated batch.
///
/// **This function deliberately cannot see the contents.** It takes the claimed
/// label and nothing else about what is in the container, which is what makes
/// the whole deception layer work: staff judge the claim, and reality happens
/// later when a body or a process actually consumes it. Passing the `Solution`
/// in here would collapse the design into "NPCs can smell poison".
///
/// `known_contraband` is the one exception, and it is not chemistry — it is
/// whether the *claim itself* names something the department already knows is
/// forbidden. Writing "meth" on a jar gets it quarantined regardless of whether
/// the jar contains meth.
pub fn assess_offer(
    claimed_label: Option<&str>,
    standing: i32,
    condition: DepartmentCondition,
    known_contraband: bool,
) -> Result<(), AidRefusal> {
    if known_contraband {
        return Err(AidRefusal::Contraband);
    }
    let under_pressure = condition >= PRESSURE_OVERRIDES_CAUTION;
    match claimed_label {
        // An unmarked container from someone the department barely knows is
        // refused — unless they are desperate enough to stop asking.
        None if standing <= TRUSTED_ENOUGH_FOR_UNLABELLED && !under_pressure => {
            Err(AidRefusal::Untrusted)
        }
        _ => Ok(()),
    }
}

/// Whether a claimed label names something the department already treats as
/// contraband.
///
/// Reads the **claim**, never the contents, and keys off the same
/// `Category::Illicit` / `controlled` / `explosive` rule Security's sweep uses
/// — so "meth" written on a jar of water is quarantined, and a jar of meth
/// labelled "saline" sails through. That asymmetry is the point: this is what
/// staff can see, and the chemistry catches up later.
fn claim_reads_as_contraband(db: &crate::chem_data::ChemDb, label: Option<&str>) -> bool {
    let Some(label) = label else {
        return false;
    };
    let label = label.to_lowercase();
    db.reagents.iter().any(|reagent| {
        let forbidden = reagent.categories.contains(&chem_sim::Category::Illicit)
            || reagent.controlled
            || reagent.explosive.is_some();
        forbidden
            && (label.contains(&reagent.name.to_lowercase())
                || label.contains(&reagent.key.to_lowercase()))
    })
}

/// A stable per-department ticket id, so a batch waiting several frames does
/// not publish a second ticket every frame.
fn assess_ticket_id(domain: JobDomain) -> super::jobs::JobTicketId {
    super::jobs::JobTicketId(super::stable_text_key(&format!(
        "aid.assess.{}",
        domain_key(domain)
    )))
}

/// How urgently staff should look at a donation. Deliberately below emergency
/// work: an unexamined beaker on a counter is not a casualty.
const ASSESS_URGENCY: f32 = 0.4;
/// Collecting for a department that is low or out of what the box holds:
/// still routine work, so an emergency always comes first, but ahead of the
/// department's everyday chores, since the box may be what it is waiting on.
/// ponytail: fixed steps; tune from measured Donate-to-collection times.
const LOW_ASSESS_URGENCY: f32 = 0.6;
const OUT_ASSESS_URGENCY: f32 = 0.75;
const ASSESS_SECONDS: f32 = 3.0;

/// Publishes one assessment ticket per department holding an unjudged batch,
/// and withdraws it once the batch has been judged or cleared.
fn publish_assessment_tickets(
    time: Res<Time>,
    intakes: Res<AidIntakes>,
    spots: Res<super::jobs::UtilitySpots>,
    mut board: ResMut<super::jobs::JobBoard>,
    statuses: Query<&PublicDepartmentStatus>,
) {
    for domain in JobDomain::ALL {
        let id = assess_ticket_id(domain);
        let waiting = intakes
            .on_counter(domain)
            .any(|batch| batch.state == AidState::AwaitingAssessment);

        if !waiting {
            // Only withdraw work nobody has started. A worker already walking
            // over keeps their claim and resolves it the ordinary way.
            if board
                .ticket(id)
                .is_some_and(|ticket| ticket.state == super::jobs::JobTicketState::Available)
            {
                board.cancel(id);
            }
            continue;
        }
        if board.ticket(id).is_some() {
            continue;
        }
        let Some(spot) = spots.get(intake_spot(domain)) else {
            continue;
        };
        board
            .publish(super::jobs::JobTicket {
                id,
                domain,
                kind: "aid.assess".into(),
                target: super::ActionTarget::Point(spot.at),
                subject: None,
                reservation: super::ReservationKey(format!("utility.spot.{}", intake_spot(domain))),
                reservation_capacity: spot.capacity,
                bucket: super::UtilityBucket::Routine,
                urgency: super::Normalized::new(
                    match statuses
                        .iter()
                        .find(|status| status.department == domain.department())
                        .filter(|status| status.takes_stock)
                        .map(|status| status.supply)
                    {
                        Some(StockLevel::Out) => OUT_ASSESS_URGENCY,
                        Some(StockLevel::Low) => LOW_ASSESS_URGENCY,
                        _ => ASSESS_URGENCY,
                    },
                )
                .expect("authored constant"),
                required_capability: super::jobs::JobCapability::new(assessment_capability(domain)),
                created_at: time.elapsed_secs(),
                deadline: None,
                risk: super::Normalized::ZERO,
                perform_seconds: ASSESS_SECONDS,
                state: super::jobs::JobTicketState::Available,
            })
            .expect("the ticket id was just checked");
    }
}

/// Applies a worker's verdict once they have actually stood at the intake and
/// finished the assessment action.
///
/// The verdict is computed *here*, at resolution, not when the ticket was
/// published — so it reads the department's condition and standing as they are
/// when the worker looks at the container, not as they were when it arrived.
/// A department that got desperate while the batch sat there decides
/// differently, which is the behaviour the whole system is for.
fn apply_assessment_results(
    mut commands: Commands,
    mut results: MessageReader<super::UtilityActionResolved>,
    mut intakes: ResMut<AidIntakes>,
    mut board: ResMut<super::jobs::JobBoard>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    status: Query<(&super::public::DepartmentStatusRow, &PublicDepartmentStatus)>,
    shelves: (
        Option<Res<super::supply::DepartmentSupplies>>,
        Option<Res<super::botany::BotanyWorkState>>,
        Option<Res<super::medical_stock::MedicalIncoming>>,
    ),
    boxes: Query<(Entity, &crate::machines::IntakeDepartment)>,
    mut sources: Query<(
        Entity,
        &crate::analysis_reports::SampleId,
        &crate::containers::Stored,
        &mut crate::containers::Container,
        Option<&crate::labels::Label>,
    )>,
) {
    let (supplies, botany, incoming) = &shelves;
    for result in results.read() {
        if result.key.action != super::UtilityActionId::PerformJob
            || result.result != super::ActionResult::Completed
        {
            continue;
        }
        let id = super::jobs::JobTicketId(result.key.target_key);
        let Some(ticket) = board.ticket(id).cloned() else {
            continue;
        };
        if ticket.kind != "aid.assess"
            || ticket.state != super::jobs::JobTicketState::Completed(result.claim)
        {
            continue;
        }
        // The ticket is this department's; take it off the board whatever we
        // decide, so a batch that vanished mid-walk cannot leave dead work.
        board.cancel(id);

        let domain = ticket.domain;
        let department = domain.department();
        let standing = shift
            .as_deref()
            .map_or(0, |shift| shift.standing(department));
        let condition = status
            .iter()
            .find(|(row, _)| row.0 == department)
            .map_or(DepartmentCondition::OnSchedule, |(_, public)| {
                public.condition
            });

        // One visit judges everything in the box, so a chemist dropping off a
        // row of bottles waits for one walk over, not one per bottle.
        let waiting: Vec<_> = intakes
            .on_counter(domain)
            .filter(|batch| batch.state == AidState::AwaitingAssessment)
            .map(|batch| {
                let working = db
                    .as_deref()
                    .map(|db| super::supply::working_units(department, &batch.contents, db));
                (
                    batch.id,
                    batch.provenance.claimed_label.clone(),
                    working,
                    batch.source,
                )
            })
            .collect();
        let mut judged = false;
        let intake = boxes
            .iter()
            .find_map(|(entity, owner)| (owner.0 == department).then_some(entity));
        let mut room = db.as_deref().map(|db| {
            handoff::shelf_room(
                department,
                &intakes,
                incoming.as_deref(),
                supplies.as_deref(),
                botany.as_deref(),
                false,
                db,
            )
        });
        for (batch_id, claimed, mut working, source) in waiting {
            if let Some(source) = source {
                let Some(batch) = intakes.get(batch_id) else {
                    continue;
                };
                let claim = &batch.contents;
                let collect = || {
                    let (db, room, intake) = (db.as_deref()?, room.as_mut()?, intake?);
                    let (entity, _, _, mut bottle, label) =
                        sources.iter_mut().find(|(_, id, stored, _, _)| {
                            id.0 == source.sample && stored.0 == intake
                        })?;
                    if label.map(|label| label.0.as_str()) != claimed.as_deref() {
                        return None;
                    }
                    let mut planned: handoff::ShelfRoom =
                        handoff::contributions(department, claim, claimed.as_deref(), db)
                            .into_iter()
                            .map(|(class, amount)| {
                                (
                                    class,
                                    amount.min(room.get(&class).copied().unwrap_or_default()),
                                )
                            })
                            .collect();
                    let fit = handoff::fit_bottle(
                        department,
                        &bottle.solution,
                        claimed.as_deref(),
                        claim.total_volume(),
                        &mut planned,
                        db,
                    );
                    if fit.portion.is_empty() {
                        return None;
                    }
                    for (class, amount) in fit.stock {
                        *room.entry(class).or_default() -= amount;
                    }
                    let portion = bottle.solution.split(fit.portion.total_volume());
                    if bottle.solution.is_empty() {
                        commands.entity(entity).despawn();
                    }
                    Some(portion)
                };
                let mut collect = collect;
                let Some(portion) = collect() else {
                    if let Some(batch) = intakes.batches.get_mut(&batch_id) {
                        batch.source = None;
                        batch.state = AidState::Returned;
                        batch.consequences_applied = true;
                    }
                    intakes.feedback(
                        domain,
                        "Transfer unavailable. Retrieve the bottle from the tray.",
                    );
                    judged = true;
                    continue;
                };
                if let (Some(batch), Some(db)) = (intakes.batches.get_mut(&batch_id), db.as_deref())
                {
                    working = Some(super::supply::working_units(department, &portion, db));
                    batch.verified = batch.verified.take().filter(|report| {
                        report.matches(&portion, db) || report.certifies_remaining(&portion, db)
                    });
                    batch.contents = portion;
                    batch.collected_submission = Some(source.review);
                    batch.source = None;
                }
            }
            let contraband = db
                .as_deref()
                .is_some_and(|db| claim_reads_as_contraband(db, claimed.as_deref()));
            // Medical shelves the bottle and only learns what it was when a
            // patient takes it, so it can judge nothing but the claim. Every
            // other department pours it straight into the tank or the kit and
            // sees at once whether it does the job.
            let verdict = if department == crate::orders::Department::Medical || contraband {
                assess_offer(claimed.as_deref(), standing, condition, contraband)
            } else if working.is_some_and(|working| working.is_positive()) {
                Ok(())
            } else {
                Err(AidRefusal::NoUse)
            };
            judged |= intakes.assess(batch_id, verdict).is_ok();
        }
        if judged {
            super::work_trace::applied(&mut commands, result);
        }
    }
}

/// What a department thinks of the person who donated, once it has an answer.
///
/// Accepting is worth less than being caught out is worth losing: helping is
/// what a decent colleague does, while handing a department something they had
/// to quarantine is a thing they remember.
const ACCEPTED_STANDING: i32 = 2;
const REJECTED_STANDING: i32 = -1;
const QUARANTINED_STANDING: i32 = -6;

/// A quarantined donation is a Security matter, not merely a social one.
const QUARANTINED_SUSPICION: i32 = 3;

/// The standing paid out for one settled batch, and the suspicion it raises.
///
/// Split out from the system so the numbers can be reasoned about without an
/// `App`. `None` means this state is not an outcome anybody has observed yet.
fn payout_for(state: AidState) -> Option<(i32, i32)> {
    match state {
        AidState::Accepted => Some((ACCEPTED_STANDING, 0)),
        AidState::Rejected => Some((REJECTED_STANDING, 0)),
        AidState::Quarantined => Some((QUARANTINED_STANDING, QUARANTINED_SUSPICION)),
        // Still in motion, or already settled by an earlier state.
        AidState::AwaitingAssessment
        | AidState::Stored
        | AidState::ReservedForUse
        | AidState::Used
        | AidState::Returned
        | AidState::Disposed => None,
    }
}

/// What an accepted batch is worth: the units in it that do the department's
/// jobs (no more than each store has room for), how much of the bottle they
/// are, and the reagent most of them are.
struct Worth {
    reagent: chem_sim::ReagentId,
    landed: chem_sim::Units,
    /// What landed in each store, by stock class, in the classes' order.
    landed_by_class: Vec<(crate::orders::Remedy, chem_sim::Units)>,
    /// Units that would have done the job but did not fit, poured away.
    spilled: chem_sim::Units,
    purity: f32,
}

/// `room` is what each class's store has room for; `None` takes it all.
fn worth(
    department: crate::orders::Department,
    contents: &chem_sim::Solution,
    db: &crate::chem_data::ChemDb,
    room: impl Fn(crate::orders::Remedy) -> Option<chem_sim::Units>,
) -> Option<Worth> {
    let mut by_class: Vec<(crate::orders::Remedy, chem_sim::Units)> =
        super::supply::stock_classes(department)
            .iter()
            .map(|class| (*class, chem_sim::Units::ZERO))
            .collect();
    let mut most: Option<(chem_sim::ReagentId, chem_sim::Units)> = None;
    for (id, amount) in contents.iter() {
        let Some(class) = super::supply::stock_class_of(department, db.reagents.get(id)) else {
            continue;
        };
        if let Some((_, units)) = by_class.iter_mut().find(|(c, _)| *c == class) {
            *units += amount;
        }
        if most.is_none_or(|(_, top)| amount >= top) {
            most = Some((id, amount));
        }
    }
    let (reagent, _) = most?;
    let units = by_class
        .iter()
        .fold(chem_sim::Units::ZERO, |sum, (_, units)| sum + *units);
    let landed_by_class: Vec<_> = by_class
        .into_iter()
        .filter(|(_, units)| units.is_positive())
        .map(|(class, units)| (class, room(class).map_or(units, |room| units.min(room))))
        .collect();
    let landed = landed_by_class
        .iter()
        .fold(chem_sim::Units::ZERO, |sum, (_, units)| sum + *units);
    let total = contents.total_volume().as_f32();
    Some(Worth {
        reagent,
        landed,
        landed_by_class,
        spilled: units - landed,
        purity: if total > 0.0 { units.as_f32() / total } else { 0.0 },
    })
}

fn donated_products(
    department: crate::orders::Department,
    batch: &AidBatch,
    worth: &Worth,
    db: &crate::chem_data::ChemDb,
) -> Vec<chem_sim::ReagentId> {
    let label = batch
        .provenance
        .claimed_label
        .as_deref()
        .unwrap_or("")
        .trim();
    if db.reagents.iter().any(|reagent| {
        (reagent.name.eq_ignore_ascii_case(label) || reagent.key.eq_ignore_ascii_case(label))
            && !batch.contents.volume_of(reagent.id).is_positive()
    }) {
        return Vec::new();
    }
    let medical = department == crate::orders::Department::Medical;
    let label = label.to_lowercase();
    let dominant = batch.contents.iter().max_by_key(|&(_, amount)| amount);
    batch
        .contents
        .iter()
        .filter_map(|(id, _)| {
            let reagent = db.reagents.get(id);
            if medical
                && (dominant.is_none_or(|(main, _)| id != main)
                    || !(label.contains(&reagent.name.to_lowercase())
                        || label.contains(&reagent.key.to_lowercase())))
            {
                return None;
            }
            let class = super::supply::stock_class_of(department, reagent)?;
            worth
                .landed_by_class
                .iter()
                .any(|&(filled, amount)| filled == class && amount.is_positive())
                .then_some(id)
        })
        .collect()
}

/// Working units that pay one delivery: Medical's is a window restock order.
fn units_per_delivery(department: crate::orders::Department) -> f32 {
    if department == crate::orders::Department::Medical {
        super::medical_stock::RESTOCK.as_f32()
    } else {
        super::supply::UNITS_PER_DELIVERY
    }
}

/// A handoff worth less than this share of a delivery pays its credits and
/// research but counts as no success, so a box of drops cannot farm stability.
const COUNTS_AS_DELIVERY: f32 = 0.5;

/// One department's visit to its box, totalled across every bottle in it.
#[derive(Default)]
struct Handoff {
    credits: u32,
    research: u32,
    /// Deliveries' worth that landed.
    share: f32,
    /// Purity weighted by share, so the total reads as one batch's.
    weighted_purity: f32,
    potency: u32,
    refused: bool,
    /// Units that did not fit and were poured away.
    spilled: f32,
    stock: Vec<(crate::orders::Remedy, chem_sim::Units)>,
    standing_gain: i32,
    standing_loss: i32,
}

/// Applies each settled batch's consequences, once: standing and suspicion,
/// and for an accepted batch what a delivery pays (credits and research)
/// scaled by how much of it did the job. Progress and station stability are
/// judged once per visit, on the whole box.
///
/// Runs on the *state*, not on a message, because the interesting outcomes
/// arrive by several routes — a worker's verdict, an inspection clearing a
/// quarantine, a body reacting later — and every one of them ends in the batch
/// simply being in a new state. `claim_payout` is what makes it exactly once
/// however many of those routes fire.
#[allow(clippy::too_many_arguments)]
fn pay_out_aid_outcomes(
    mut intakes: ResMut<AidIntakes>,
    mut shift: Option<ResMut<crate::orders::Shift>>,
    mut suspicion: Option<ResMut<crate::antagonist::SecuritySuspicion>>,
    mut supplies: Option<ResMut<super::supply::DepartmentSupplies>>,
    mut knowledge: Option<ResMut<crate::knowledge::Knowledge>>,
    mut radio: Option<ResMut<crate::radio::RadioLog>>,
    mut stability: Option<ResMut<Messages<crate::instability::StabilityEvent>>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    incoming: Option<Res<super::medical_stock::MedicalIncoming>>,
    mut stores: (
        Option<ResMut<super::botany::BotanyWorkState>>,
        Option<ResMut<super::security_asks::SecurityAsks>>,
    ),
) {
    use crate::instability::{StabilityEvent, StabilityFailure, StabilityOrderKind};
    // Medical's room per class, worked out once and spent bottle by bottle.
    let mut shelf_room = None;
    let mut settled: Vec<(AidBatchId, AidState, JobDomain)> = intakes
        .iter()
        .filter(|batch| !batch.consequences_applied && payout_for(batch.state).is_some())
        .map(|batch| (batch.id, batch.state, batch.provenance.domain))
        .collect();
    // Loading order, so a store with room for part of a box fills from the
    // first bottle in, whatever order the bookkeeping happens to iterate in.
    settled.sort_by_key(|(id, ..)| *id);

    let mut handoffs: std::collections::HashMap<JobDomain, Handoff> = default();
    let mut mastery_submissions = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (id, state, domain) in settled {
        let Some((standing, suspicion_delta)) = payout_for(state) else {
            continue;
        };
        if intakes.claim_payout(id).is_err() {
            continue;
        }
        let department = domain.department();
        let medical = department == crate::orders::Department::Medical;
        let handoff = handoffs.entry(domain).or_default();
        handoff.refused |= state == AidState::Rejected;

        let mut landed = chem_sim::Units::ZERO;
        // Whether any of a Medical bottle stays on the shelf.
        let mut kept = true;
        if state == AidState::Accepted && medical {
            if let Some(db) = db.as_deref() {
                let room = shelf_room
                    .get_or_insert_with(|| medical_room(&intakes, incoming.as_deref(), db));
                if let Some(batch) = intakes.batches.get_mut(&id) {
                    if batch.guarded {
                        if let Some(label) = batch.provenance.claimed_label.as_deref() {
                            for index in treated_classes(db, label) {
                                room[index] = (room[index] - batch.contents.total_volume())
                                    .clamp_non_negative();
                            }
                        }
                    } else {
                        handoff.spilled += fit_on_shelf(batch, room, db).as_f32();
                    }
                    kept = !batch.contents.is_empty();
                    for (class, amount) in handoff::contributions(
                        department,
                        &batch.contents,
                        batch.provenance.claimed_label.as_deref(),
                        db,
                    ) {
                        add_shelved_amount(&mut handoff.stock, class, amount);
                    }
                }
            }
        }
        if state == AidState::Accepted {
            if let (Some(db), Some(batch)) = (db.as_deref(), intakes.get(id)) {
                let room = |class| {
                    class_room(department, class, supplies.as_deref(), stores.0.as_deref())
                        .filter(|_| !medical)
                };
                if let Some(worth) = worth(department, &batch.contents, db, room) {
                    landed = worth.landed;
                    handoff.spilled += worth.spilled.as_f32();
                    if !medical {
                        for &(class, amount) in &worth.landed_by_class {
                            add_shelved_amount(&mut handoff.stock, class, amount);
                        }
                    }
                    let supplies = supplies.as_deref_mut();
                    match department {
                        crate::orders::Department::Medical => {}
                        crate::orders::Department::Botany if stores.0.is_some() => {
                            super::botany::stock_botany(
                                stores.0.as_deref_mut().expect("checked"),
                                supplies,
                                &batch.contents,
                                &worth.landed_by_class,
                                db,
                            );
                        }
                        crate::orders::Department::Security if stores.1.is_some() => {
                            let restraint = worth
                                .landed_by_class
                                .iter()
                                .find_map(|&(class, amount)| {
                                    (class == crate::orders::Remedy::Restraint).then_some(amount)
                                })
                                .unwrap_or_default();
                            let mut supplies = supplies;
                            if restraint.is_positive() {
                                super::security_asks::stock_kit(
                                    stores.1.as_deref_mut().expect("checked"),
                                    supplies.as_deref_mut(),
                                    &batch.contents,
                                    restraint,
                                    db,
                                );
                            }
                            if let Some(supplies) = supplies {
                                for &(class, amount) in &worth.landed_by_class {
                                    if class != crate::orders::Remedy::Restraint {
                                        supplies.refill_class(department, class, amount);
                                    }
                                }
                            }
                        }
                        _ => {
                            if let Some(supplies) = supplies {
                                for &(class, amount) in &worth.landed_by_class {
                                    supplies.refill_class(department, class, amount);
                                }
                            }
                        }
                    }
                    if let Some(submission) = batch.collected_submission {
                        mastery_submissions
                            .entry(submission)
                            .or_default()
                            .extend(donated_products(department, batch, &worth, db));
                    }
                    let share = landed.as_f32() / units_per_delivery(department);
                    let scaled = |amount: u32| (amount as f32 * share).round() as u32;
                    let potency = db.reagents.get(worth.reagent).potency;
                    let steps = db
                        .synthesis_steps()
                        .get(&worth.reagent)
                        .copied()
                        .unwrap_or(0);
                    handoff.credits = handoff.credits.saturating_add(scaled(
                        crate::orders::delivery_pay(steps, potency, worth.purity),
                    ));
                    handoff.research += scaled(
                        crate::knowledge::research_for_delivery_at_purity(potency, worth.purity),
                    );
                    handoff.share += share;
                    handoff.weighted_purity += worth.purity * share;
                    handoff.potency = handoff.potency.max(potency);
                }
            }
        }
        // A bottle the store had no room for earns nothing, not even thanks.
        // Medical believes a plausible label, so its thanks never wait on
        // what was really inside, only on the bottle finding room.
        let thanked = state != AidState::Accepted || (medical && kept) || landed.is_positive();
        if thanked {
            handoff.standing_gain = handoff.standing_gain.max(standing);
            handoff.standing_loss = handoff.standing_loss.min(standing);
        }
        if suspicion_delta != 0 {
            if let Some(suspicion) = suspicion.as_deref_mut() {
                crate::antagonist::nudge_suspicion(suspicion, suspicion_delta);
            }
        }
    }

    if let (Some(db), Some(knowledge)) = (db.as_deref(), knowledge.as_deref_mut()) {
        for products in mastery_submissions
            .into_values()
            .filter(|products| !products.is_empty())
        {
            let notices = knowledge.credit_mastery(
                db,
                products,
                crate::knowledge::mastery::Contribution::Donation,
            );
            if let Some(radio) = radio.as_deref_mut() {
                for notice in notices {
                    radio.push(notice);
                }
            }
        }
    }

    for (domain, handoff) in handoffs {
        if let Some(shift) = shift.as_deref_mut() {
            shift.adjust(
                domain.department(),
                handoff.standing_gain + handoff.standing_loss,
            );
            if handoff.credits > 0 {
                shift.bank_pay(domain.department().label(), handoff.credits);
            }
        }
        if handoff.research > 0 {
            if let Some(knowledge) = knowledge.as_deref_mut() {
                knowledge.award_research(handoff.research);
            }
        }
        if handoff.spilled >= 1.0 {
            intakes.feedback(
                domain,
                &format!(
                    "{} restocked. {}u excess discarded.",
                    domain.department().label(),
                    handoff.spilled.round() as u32
                ),
            );
        } else if !handoff.stock.is_empty() {
            let department = domain.department();
            let lines: Vec<_> = handoff
                .stock
                .iter()
                .map(|&(class, amount)| {
                    format!("{} {amount}", super::supply::stock_name(department, class))
                })
                .collect();
            intakes.feedback(domain, &format!("Shelved {}.", lines.join(" · ")));
        }
        let event = if handoff.share >= COUNTS_AS_DELIVERY {
            if let Some(shift) = shift.as_deref_mut() {
                shift.succeeded += 1;
            }
            StabilityEvent::OrderSucceeded {
                kind: StabilityOrderKind::Normal,
                purity: handoff.weighted_purity / handoff.share,
                potency: handoff.potency,
                remaining_fraction: 0.0,
            }
        } else if handoff.refused {
            // Handed something it had no use for: a botched order.
            StabilityEvent::OrderFailed {
                kind: StabilityOrderKind::Normal,
                failure: StabilityFailure::Impure,
            }
        } else {
            continue;
        };
        if let Some(stability) = stability.as_deref_mut() {
            stability.write(event);
        }
    }
}

fn add_shelved_amount(
    stock: &mut Vec<(crate::orders::Remedy, chem_sim::Units)>,
    class: crate::orders::Remedy,
    amount: chem_sim::Units,
) {
    if let Some((_, total)) = stock.iter_mut().find(|(existing, _)| *existing == class) {
        *total += amount;
    } else if amount.is_positive() {
        stock.push((class, amount));
    }
}

/// Moves paid-out accepted batches onto the shelf. Chained after
/// [`pay_out_aid_outcomes`] so the payout always sees `Accepted` first.
fn shelve_accepted_aid(mut intakes: ResMut<AidIntakes>) {
    intakes.shelve_settled();
}

/// How loudly a handoff registers to anyone nearby. Moderate on purpose: this
/// is somebody setting a container down on a counter, not a shout.
const HANDOFF_STRENGTH: f32 = 0.55;

/// Turns a completed handoff into something people can actually witness.
///
/// The kind is [`super::StimulusKind::SuspiciousHandling`] for *every* donation,
/// honest or not. Nobody watching a container change hands learns what is in
/// it — they learn that it happened. Separating the two would make the memory
/// itself a detector, which is precisely what
/// `a_witness_cannot_tell_an_honest_donation_from_a_covert_one` forbids.
fn witness_aid_offers(
    mut offers: MessageReader<AidOffered>,
    mut stimuli: MessageWriter<super::Stimulus>,
) {
    for offer in offers.read() {
        stimuli.write(
            super::Stimulus::new(super::StimulusKind::SuspiciousHandling, offer.at)
                .by(offer.contributor)
                .with_strength(HANDOFF_STRENGTH),
        );
    }
}

fn reset_aid(mut intakes: ResMut<AidIntakes>) {
    *intakes = AidIntakes::default();
}

/// Publishes each department's intake state for the Crew menu.
fn publish_aid_status(
    intakes: Res<AidIntakes>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    incoming: Option<Res<super::medical_stock::MedicalIncoming>>,
    shelves: (
        Option<Res<super::botany::BotanyWorkState>>,
        Option<Res<super::supply::DepartmentSupplies>>,
    ),
    mut radio: Option<ResMut<crate::radio::RadioLog>>,
    mut rows: Query<(&super::public::DepartmentStatusRow, &mut PublicAidStatus)>,
) {
    let (botany, supplies) = shelves;
    for (row, mut status) in &mut rows {
        let domain = JobDomain::from_department(row.0);
        let stock = db.as_deref().map_or_else(Vec::new, |db| {
            handoff::readings(
                row.0,
                &intakes,
                incoming.as_deref(),
                supplies.as_deref(),
                botany.as_deref(),
                db,
            )
        });
        // The newest batch, wherever it is now. Reading only the intake would
        // make a donation's "Stored" outcome vanish the frame it was shelved.
        let batch = intakes.latest(domain);
        let next = PublicAidStatus {
            department: row.0,
            state: batch.map(|batch| batch.state),
            claimed_label: batch.and_then(|batch| batch.provenance.claimed_label.clone()),
            stock,
            notice: intakes.feedback.get(&domain).cloned(),
        };
        if *status != next {
            if domain == JobDomain::Medical && status.state != next.state {
                if let (Some(state), Some(radio)) = (next.state, radio.as_deref_mut()) {
                    radio.push(
                        crate::radio::RadioEntry::new(
                            crate::radio::RadioChannel::Medical,
                            format!(
                                "{}: {}.",
                                state.label(),
                                next.claimed_label
                                    .as_deref()
                                    .unwrap_or("unlabelled medicine")
                            ),
                        )
                        .speaker("Medical Desk".to_string()),
                    );
                }
            }
            *status = next;
        }
    }
}

pub(super) fn register(app: &mut App) {
    // Carries only a department, so there is no `Entity` for `MapEntities` to
    // translate — the same reasoning as `AnswerApproachRequested`.
    app.add_client_message::<OfferAidRequested>(Channel::Ordered)
        .add_message::<AidOffered>()
        .init_resource::<AidIntakes>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            reset_aid
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            Update,
            (
                handoff::keep_donation_lever,
                handle_aid_offers,
                witness_aid_offers,
                apply_assessment_results,
                pay_out_aid_outcomes.after(crate::knowledge::mastery::record_manufacture),
                shelve_accepted_aid,
                publish_assessment_tickets,
                seal_donation_boxes,
                handoff::publish_reviews,
            )
                .chain()
                .after(crate::machines::handle_take)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        )
        .add_systems(
            Update,
            publish_aid_status
                .in_set(super::UtilityAiSet::Publish)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    fn provenance(label: Option<&str>) -> AidProvenance {
        AidProvenance {
            contributor: Entity::from_bits(1),
            claimed_label: label.map(str::to_string),
            offered_at: 0.0,
            domain: JobDomain::Medical,
        }
    }

    fn solution(units: i32) -> chem_sim::Solution {
        let mut solution = chem_sim::Solution::unbounded();
        let _ = solution.add(chem_sim::ReagentId(1), chem_sim::Units::whole(units));
        solution
    }

    fn offered() -> (AidIntakes, AidBatchId) {
        let mut intakes = AidIntakes::default();
        let id = intakes
            .offer(JobDomain::Medical, provenance(Some("saline")), solution(10))
            .unwrap();
        (intakes, id)
    }

    /// Every `utility_spot` the shipped map authors, as `(id, x, y, z, capacity)`
    /// in raw map units.
    ///
    /// Read straight out of `lab.map` rather than through the asset pipeline:
    /// the pipeline needs a running App with a loaded scene, and what these
    /// tests are actually guarding is the *authoring*, which is text.
    fn authored_utility_spots() -> Vec<(String, [f32; 3], usize)> {
        let map = include_str!("../../assets/maps/lab.map");
        let mut spots = Vec::new();
        for block in map.split('{') {
            if !block.contains("\"classname\" \"utility_spot\"") {
                continue;
            }
            let field = |key: &str| -> Option<&str> {
                block
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(&format!("\"{key}\" \"")))
                    .and_then(|rest| rest.strip_suffix('"'))
            };
            let (Some(id), Some(origin), Some(capacity)) =
                (field("id"), field("origin"), field("capacity"))
            else {
                continue;
            };
            let coords: Vec<f32> = origin
                .split_whitespace()
                .filter_map(|part| part.parse().ok())
                .collect();
            let [x, y, z] = coords[..] else { continue };
            spots.push((
                id.to_string(),
                [x, y, z],
                capacity.parse().expect("authored capacity is a number"),
            ));
        }
        spots
    }

    #[test]
    fn every_department_has_an_authored_intake_on_the_real_map() {
        // The offer handler refuses a department whose spot is missing, so a
        // typo in either the map or `intake_spot` disables aid for that
        // department in complete silence. Checking the shipped map rather than
        // a fixture is the only thing that surfaces it.
        //
        // Placement is *not* checked here:
        // `lab::tb_map::utility_spots_are_unique_walkable_and_routable` already
        // proves every authored spot stands on walkable floor and can route to
        // the counter, which is a stronger check than anything this module
        // could restate. This test only proves the two names agree.
        let spots = authored_utility_spots();
        for domain in JobDomain::ALL {
            let id = intake_spot(domain);
            let (_, _, capacity) = spots
                .iter()
                .find(|(spot, _, _)| spot == id)
                .unwrap_or_else(|| panic!("{domain:?} has no authored '{id}' in lab.map"));
            assert_eq!(*capacity, 1, "{id} must be a single counter surface");
        }
    }

    #[test]
    fn no_two_departments_share_one_intake_counter() {
        // Pointing two departments at one origin would let a donation to
        // Cargo be assessed by Medical, and would make the single-slot guard
        // meaningless because both slots are physically the same surface.
        let spots = authored_utility_spots();
        let mut origins = Vec::new();
        for domain in JobDomain::ALL {
            let id = intake_spot(domain);
            let (_, at, _) = spots
                .iter()
                .find(|(spot, _, _)| spot == id)
                .expect("checked above");
            assert!(
                !origins.contains(at),
                "{domain:?}'s intake reuses another department's counter at {at:?}",
            );
            origins.push(*at);
        }
    }

    #[test]
    fn a_labelled_offer_from_anyone_is_accepted_on_a_quiet_shift() {
        assert_eq!(
            assess_offer(Some("saline"), 0, DepartmentCondition::OnSchedule, false),
            Ok(()),
        );
    }

    #[test]
    fn an_unmarked_container_from_a_stranger_is_refused() {
        assert_eq!(
            assess_offer(None, 0, DepartmentCondition::OnSchedule, false),
            Err(AidRefusal::Untrusted),
        );
    }

    #[test]
    fn standing_buys_the_benefit_of_the_doubt_on_an_unmarked_container() {
        // Trust changes what staff *believe*. It is checked separately, in
        // `trust_never_changes_what_is_actually_in_the_container`, that it
        // changes nothing about the chemistry.
        assert_eq!(
            assess_offer(None, 40, DepartmentCondition::OnSchedule, false),
            Ok(()),
        );
    }

    #[test]
    fn a_strained_department_accepts_what_a_calm_one_would_refuse() {
        // The lever the entire system turns on. Same person, same unmarked
        // container, different day.
        let calm = assess_offer(None, 0, DepartmentCondition::Busy, false);
        let swamped = assess_offer(None, 0, DepartmentCondition::Strained, false);
        assert_eq!(calm, Err(AidRefusal::Untrusted));
        assert_eq!(swamped, Ok(()));
    }

    #[test]
    fn a_contraband_claim_is_refused_however_trusted_the_donor_and_however_desperate() {
        // No amount of standing or pressure legitimizes it — the plan is
        // explicit that contraband does not become legal because it was
        // donated.
        for standing in [-40, 0, 40] {
            for condition in [
                DepartmentCondition::OnSchedule,
                DepartmentCondition::Strained,
                DepartmentCondition::Emergency,
            ] {
                assert_eq!(
                    assess_offer(Some("meth"), standing, condition, true),
                    Err(AidRefusal::Contraband),
                    "standing {standing}, {condition:?}",
                );
            }
        }
    }

    #[test]
    fn trust_never_changes_what_is_actually_in_the_container() {
        // Two identical poisoned batches, one from a stranger and one from a
        // friend. The friend's is accepted and the stranger's refused — and
        // both still hold exactly what was poured in.
        let mut trusted = AidIntakes::default();
        let a = trusted
            .offer(JobDomain::Medical, provenance(None), solution(10))
            .unwrap();
        trusted
            .assess(
                a,
                assess_offer(None, 40, DepartmentCondition::OnSchedule, false),
            )
            .unwrap();

        let mut stranger = AidIntakes::default();
        let b = stranger
            .offer(JobDomain::Medical, provenance(None), solution(10))
            .unwrap();
        stranger
            .assess(
                b,
                assess_offer(None, 0, DepartmentCondition::OnSchedule, false),
            )
            .unwrap();

        assert_eq!(trusted.get(a).unwrap().state, AidState::Accepted);
        assert_eq!(stranger.get(b).unwrap().state, AidState::Rejected);
        assert_eq!(
            trusted
                .get(a)
                .unwrap()
                .contents
                .volume_of(chem_sim::ReagentId(1)),
            stranger
                .get(b)
                .unwrap()
                .contents
                .volume_of(chem_sim::ReagentId(1)),
            "the verdict changed, the chemistry did not",
        );
    }

    #[test]
    fn every_department_can_actually_judge_its_own_donations() {
        // The ticket requires this capability. A department whose roster
        // lacked it would publish work nobody in the station is qualified to
        // claim, and the batch would sit in the intake forever.
        for domain in JobDomain::ALL {
            let roster = super::super::roster_of(domain);
            let capability = assessment_capability(domain);
            assert!(
                roster.capabilities.contains(&capability),
                "{domain:?}'s roster cannot claim its own '{capability}' ticket",
            );
        }
    }

    fn payout_app() -> App {
        let mut app = App::new();
        app.init_resource::<AidIntakes>()
            .init_resource::<crate::orders::Shift>()
            .init_resource::<crate::antagonist::SecuritySuspicion>()
            .add_systems(Update, pay_out_aid_outcomes);
        app
    }

    fn settle(app: &mut App, verdict: Result<(), AidRefusal>) -> AidBatchId {
        let mut intakes = app.world_mut().resource_mut::<AidIntakes>();
        let id = intakes
            .offer(JobDomain::Medical, provenance(Some("saline")), solution(10))
            .unwrap();
        intakes.assess(id, verdict).unwrap();
        app.update();
        id
    }

    fn medical_standing(app: &App) -> i32 {
        app.world()
            .resource::<crate::orders::Shift>()
            .standing(crate::orders::Department::Medical)
    }

    #[test]
    fn a_helpful_donation_earns_standing_with_the_department_that_took_it() {
        let mut app = payout_app();
        settle(&mut app, Ok(()));
        assert_eq!(medical_standing(&app), ACCEPTED_STANDING);
    }

    #[test]
    fn a_quarantined_donation_costs_standing_and_draws_security_attention() {
        let mut app = payout_app();
        settle(&mut app, Err(AidRefusal::Contraband));
        assert_eq!(medical_standing(&app), QUARANTINED_STANDING);
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            QUARANTINED_SUSPICION,
        );
    }

    #[test]
    fn an_ordinary_rejection_is_a_smaller_matter_than_a_quarantine() {
        // Being turned down is awkward; being quarantined means Security has
        // your name. These must not be the same number.
        let mut refused = payout_app();
        settle(&mut refused, Err(AidRefusal::Untrusted));
        let mut held = payout_app();
        settle(&mut held, Err(AidRefusal::Contraband));

        assert!(medical_standing(&refused) > medical_standing(&held));
        assert_eq!(
            refused
                .world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            0,
            "an ordinary refusal is not a Security matter",
        );
    }

    #[test]
    fn a_settled_batch_pays_out_exactly_once_however_many_frames_pass() {
        // The guard that matters. `pay_out_aid_outcomes` runs every frame and
        // reads state rather than a message, so without `claim_payout` a
        // single donation would pay standing forever.
        let mut app = payout_app();
        settle(&mut app, Ok(()));
        let after_first = medical_standing(&app);
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(medical_standing(&app), after_first);
    }

    #[test]
    fn a_batch_still_being_handled_has_not_paid_out_yet() {
        // Standing is for outcomes, not for handing something over. A batch
        // sitting unassessed must move nothing.
        let mut app = payout_app();
        let id = app
            .world_mut()
            .resource_mut::<AidIntakes>()
            .offer(JobDomain::Medical, provenance(Some("saline")), solution(10))
            .unwrap();
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(medical_standing(&app), 0);
        assert!(
            !app.world()
                .resource::<AidIntakes>()
                .get(id)
                .unwrap()
                .consequences_applied
        );
    }

    #[test]
    fn a_cleared_quarantine_does_not_refund_the_standing_it_cost() {
        // Inspection can clear a hold, but the department still remembers
        // being handed something they had to lock up. A second payout here
        // would let a player farm standing by donating contraband and then
        // waiting for it to be cleared.
        let mut app = payout_app();
        let id = settle(&mut app, Err(AidRefusal::Contraband));
        let after_quarantine = medical_standing(&app);

        app.world_mut()
            .resource_mut::<AidIntakes>()
            .advance(id, AidState::Accepted)
            .unwrap();
        app.update();
        assert_eq!(medical_standing(&app), after_quarantine);
    }

    /// The whole chain in one app: offer → ticket → claim → resolve → verdict
    /// → payout.
    ///
    /// Every other test in this module drives one seam. This one wires the
    /// systems in the order `register` does and lets a donation travel the
    /// full distance, because the seams passing individually does not prove
    /// the chain connects — a mismatched `target_key`, a ticket kind typo, or
    /// a system-order slip would leave every unit test green and the feature
    /// dead in the built game.
    fn end_to_end_app() -> App {
        let mut app = App::new();
        let mut spots = super::super::jobs::UtilitySpots::default();
        spots.insert(intake_spot(JobDomain::Medical), SPOT, 1);
        app.init_resource::<Time>()
            .init_resource::<AidIntakes>()
            .init_resource::<super::super::jobs::JobBoard>()
            .init_resource::<crate::orders::Shift>()
            .init_resource::<crate::antagonist::SecuritySuspicion>()
            .insert_resource(real_db())
            .insert_resource(spots)
            .add_message::<FromClient<OfferAidRequested>>()
            .add_message::<FromClient<crate::interaction::InteractRequested>>()
            .add_message::<AidOffered>()
            .add_message::<super::super::Stimulus>()
            .add_message::<super::super::UtilityActionResolved>()
            .add_systems(
                Update,
                (
                    handle_aid_offers,
                    witness_aid_offers,
                    apply_assessment_results,
                    pay_out_aid_outcomes,
                    shelve_accepted_aid,
                    publish_assessment_tickets,
                    seal_donation_boxes,
                )
                    .chain(),
            );
        app
    }

    /// Stands in for the utility kernel finishing the job: the worker claimed
    /// the ticket, walked there, and performed it. Uses the same `target_key`
    /// the real `PerformJob` action carries — the ticket id — so a divergence
    /// between the two shows up here.
    fn worker_finishes_assessment(app: &mut App, worker: Entity) {
        worker_finishes(app, worker, JobDomain::Medical);
    }

    /// A worker from `domain` has collected and judged its box.
    fn worker_finishes(app: &mut App, worker: Entity, domain: JobDomain) {
        let id = assess_ticket_id(domain);
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        app.world_mut()
            .resource_mut::<super::super::jobs::JobBoard>()
            .claim(id, claim)
            .expect("the ticket was published and available");
        app.world_mut()
            .resource_mut::<super::super::jobs::JobBoard>()
            .resolve(id, claim, super::super::ActionResult::Completed)
            .expect("the worker completed it");
        app.world_mut()
            .write_message(super::super::UtilityActionResolved {
                agent: worker,
                key: super::super::ActionKey {
                    action: super::super::UtilityActionId::PerformJob,
                    target_key: id.0,
                },
                claim,
                result: super::super::ActionResult::Completed,
            });
        app.update();
    }

    #[test]
    fn a_real_medical_worker_is_eligible_for_the_assessment_ticket() {
        // The link my end-to-end harness fakes. The kernel turns a routine
        // ticket into a candidate purely through `available_to` — domain plus
        // capability — so if the roster, the published ticket, and the
        // capability constant ever disagree, no candidate is generated, no
        // warning is printed, and the batch sits in the intake forever.
        let mut app = end_to_end_app();
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);

        let board = app.world().resource::<super::super::jobs::JobBoard>();
        let ticket = board
            .ticket(assess_ticket_id(JobDomain::Medical))
            .expect("published");

        let roster = super::super::roster_of(JobDomain::Medical);
        let nurse = roster
            .profile_for(roster.support[0])
            .expect("a support worker has a profile");
        assert!(
            ticket.available_to(&nurse),
            "Medical support cannot take Medical's own assessment ticket",
        );
        assert_eq!(board.available_for(&nurse).count(), 1);

        // And it is genuinely department-scoped: Cargo cannot wander in.
        let cargo = super::super::roster_of(JobDomain::Cargo);
        let hauler = cargo
            .profile_for(cargo.support[0])
            .expect("a Cargo worker has a profile");
        assert!(!ticket.available_to(&hauler));
    }

    #[test]
    fn an_assessment_ticket_needs_no_witness_so_it_is_never_perception_gated() {
        // Routine candidates pass through `may_respond_to(memory, subject)`. A
        // ticket carrying a `subject` would be invisible to anyone who had not
        // seen that body — correct for a casualty, fatal for a beaker sitting
        // in plain sight on a counter.
        let mut app = end_to_end_app();
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);
        let ticket = app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .cloned()
            .expect("published");
        assert_eq!(ticket.subject, None);
        assert!(super::super::perception::may_respond_to(
            None,
            ticket.subject,
            0.0
        ));
    }

    #[test]
    fn a_labelled_donation_travels_the_whole_chain_and_earns_standing() {
        let mut app = end_to_end_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        app.world_mut()
            .entity_mut(container)
            .insert(crate::labels::Label("Kelotane".into()));
        let worker = app.world_mut().spawn_empty().id();

        request_offer(&mut app);
        // The ticket exists and names a capability a real Medical worker holds.
        let ticket = app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .cloned()
            .expect("the offer published assessment work");
        assert!(super::super::roster_of(JobDomain::Medical)
            .capabilities
            .contains(&ticket.required_capability.0.as_str()));

        worker_finishes_assessment(&mut app, worker);

        // Accepted, paid, and moved off the counter onto the shelf — the end
        // of the chain is stock Medical can use, not a batch left in the slot.
        let intakes = app.world().resource::<AidIntakes>();
        assert!(intakes.in_intake(JobDomain::Medical).is_none());
        let batch = intakes
            .shelf(JobDomain::Medical)
            .next()
            .expect("the donation is on the shelf");
        assert!(batch.consequences_applied, "the outcome was paid out");
        assert_eq!(
            app.world()
                .resource::<crate::orders::Shift>()
                .standing(crate::orders::Department::Medical),
            ACCEPTED_STANDING,
        );
        // And the work is off the board rather than left for a second worker.
        assert!(app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .is_none());
    }

    #[test]
    fn an_unmarked_medical_donation_is_refused_before_assessment() {
        let mut app = end_to_end_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        app.world_mut()
            .entity_mut(container)
            .remove::<crate::labels::Label>();
        request_offer(&mut app);
        let intakes = app.world().resource::<AidIntakes>();
        assert!(intakes.is_empty());
        assert_eq!(
            intakes.feedback.get(&JobDomain::Medical).map(String::as_str),
            Some("Treatment label required")
        );
        assert!(app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .is_empty());
        assert!(app.world().get_entity(container).is_ok());
        assert_eq!(medical_standing(&app), 0);
    }

    #[test]
    fn a_contraband_claim_travels_the_chain_into_quarantine_and_security_notices() {
        let mut app = end_to_end_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        // No ChemDb in this fixture, so drive the same path a known-contraband
        // claim takes by naming it in the verdict directly. The claim-matching
        // itself is covered by `a_contraband_claim_is_refused_however_...`.
        app.world_mut()
            .entity_mut(container)
            .insert(crate::labels::Label("Kelotane".into()));
        request_offer(&mut app);
        let id = app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .assess(id, Err(AidRefusal::Contraband))
            .unwrap();
        app.update();

        assert_eq!(
            app.world().resource::<AidIntakes>().get(id).unwrap().state,
            AidState::Quarantined,
        );
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            QUARANTINED_SUSPICION,
        );
    }

    /// The loop has to close, or aid is a one-shot for the whole career.
    ///
    /// This test used to advance the first batch to `Stored` and clear the
    /// intake *by hand* — the one step no production system ever took. So it
    /// passed while the real game jammed: the first accepted donation sat in
    /// Medical's intake forever and every later offer failed silently with
    /// `IntakeOccupied`. It now lets the real chain shelve the batch.
    ///
    /// Falsified by holding the box shut on anything but an uncollected
    /// donation: the second offer is refused and `len()` stays at 1.
    #[test]
    fn a_second_donation_fits_once_the_first_is_shelved() {
        let mut app = end_to_end_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        // Labelled, so the department accepts it — an unmarked container from
        // a stranger is rejected, and a rejected batch is returned or disposed
        // of rather than stored.
        app.world_mut()
            .entity_mut(container)
            .insert(crate::labels::Label("Kelotane".into()));
        let worker = app.world_mut().spawn_empty().id();
        request_offer(&mut app);
        worker_finishes_assessment(&mut app, worker);

        {
            let intakes = app.world().resource::<AidIntakes>();
            assert!(
                intakes.in_intake(JobDomain::Medical).is_none(),
                "an accepted donation leaves the counter on its own",
            );
            assert_eq!(intakes.shelf(JobDomain::Medical).count(), 1);
        }

        // A fresh bottle in the reopened box.
        load_bottle(&mut app, 5);
        request_offer(&mut app);

        let intakes = app.world().resource::<AidIntakes>();
        assert_eq!(intakes.len(), 2, "the intake took a second donation");
        assert_eq!(
            intakes.in_intake(JobDomain::Medical).unwrap().state,
            AidState::AwaitingAssessment,
        );
        // And the second batch published its own assessment work.
        assert!(app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .is_some());
    }

    #[test]
    fn a_donation_survives_a_save_round_trip_with_its_real_contents() {
        let (mut intakes, id) = offered();
        intakes.assess(id, Ok(())).unwrap();

        let records = intakes.snapshot();
        let text = ron::ser::to_string(&records).unwrap();
        let decoded: Vec<AidRecord> = ron::from_str(&text).unwrap();

        let mut restored = AidIntakes::default();
        restored.restore(&decoded, Entity::PLACEHOLDER);
        let batch = restored
            .in_intake(JobDomain::Medical)
            .expect("the department still holds it");
        assert_eq!(batch.state, AidState::Accepted);
        assert_eq!(batch.provenance.claimed_label.as_deref(), Some("saline"));
        assert_eq!(
            batch.contents.volume_of(chem_sim::ReagentId(1)),
            chem_sim::Units::whole(10),
            "the real contents crossed the save, not just the claim",
        );
    }

    #[test]
    fn a_finished_donation_is_not_resurrected_by_a_reload() {
        // A used batch is gone. Writing it would put a container back on a
        // counter the department has already cleared, and — worse — hand a
        // second dose to whatever consumes it next.
        let (mut intakes, id) = offered();
        intakes.assess(id, Ok(())).unwrap();
        intakes.advance(id, AidState::Stored).unwrap();
        intakes.advance(id, AidState::ReservedForUse).unwrap();
        intakes.advance(id, AidState::Used).unwrap();
        assert!(intakes.snapshot().is_empty());
    }

    #[test]
    fn a_reload_does_not_re_pay_a_donation_that_already_settled() {
        // `consequences_applied` has to cross the save. Without it every
        // reload would pay standing again for the same accepted batch, and
        // closing the game would become a way to farm it.
        let (mut intakes, id) = offered();
        intakes.assess(id, Ok(())).unwrap();
        intakes.claim_payout(id).unwrap();

        let mut restored = AidIntakes::default();
        restored.restore(&intakes.snapshot(), Entity::PLACEHOLDER);
        let batch = restored.in_intake(JobDomain::Medical).unwrap();
        assert!(batch.consequences_applied);
        assert_eq!(restored.claim_payout(batch.id), Err(AidError::AlreadyPaid));
    }

    /// Offers, accepts, pays and shelves one batch, the way the live chain
    /// does, and returns its id.
    fn shelve_one(intakes: &mut AidIntakes, label: &str, units: i32) -> AidBatchId {
        let id = intakes
            .offer(JobDomain::Medical, provenance(Some(label)), solution(units))
            .unwrap();
        intakes.assess(id, Ok(())).unwrap();
        intakes.claim_payout(id).unwrap();
        assert_eq!(intakes.shelve_settled(), 1);
        id
    }

    /// A stocked department is several bottles, and a reload must keep all of
    /// them. `restore` used to route every record through the one-per-department
    /// intake slot, which silently kept the first and dropped the rest.
    ///
    /// Falsified by removing the `on_shelf` exemption in `restore`: only one
    /// batch comes back.
    #[test]
    fn a_shelf_of_three_batches_survives_a_reload() {
        let mut intakes = AidIntakes::default();
        for label in ["kelotane", "bicaridine", "dylovene"] {
            shelve_one(&mut intakes, label, 15);
        }

        let text = ron::ser::to_string(&intakes.snapshot()).unwrap();
        let decoded: Vec<AidRecord> = ron::from_str(&text).unwrap();
        let mut restored = AidIntakes::default();
        restored.restore(&decoded, Entity::PLACEHOLDER);

        let labels: Vec<_> = restored
            .shelf(JobDomain::Medical)
            .filter_map(|batch| batch.provenance.claimed_label.clone())
            .collect();
        assert_eq!(labels.len(), 3, "every bottle on the shelf came back");
        assert!(
            restored.in_intake(JobDomain::Medical).is_none(),
            "shelved stock is not sitting on the counter",
        );
    }

    /// Careers saved before this fix hold an `Accepted`, already-paid batch
    /// jammed in the intake. The shelving step has to free it on load, or those
    /// players stay locked out of donating for good.
    #[test]
    fn a_batch_jammed_in_an_old_save_is_shelved_on_load() {
        let (mut intakes, id) = offered();
        intakes.assess(id, Ok(())).unwrap();
        intakes.claim_payout(id).unwrap();
        // What an old save wrote: accepted, paid, never moved.
        let mut restored = AidIntakes::default();
        restored.restore(&intakes.snapshot(), Entity::PLACEHOLDER);
        assert!(restored.in_intake(JobDomain::Medical).is_some());

        assert_eq!(restored.shelve_settled(), 1);
        assert!(restored.in_intake(JobDomain::Medical).is_none());
        assert!(restored
            .offer(JobDomain::Medical, provenance(Some("saline")), solution(5))
            .is_ok());
    }

    /// Stocking is only worth it if a bottle is several patients' worth.
    /// `take_contents` drains a whole batch into one body; the shelf draws a
    /// dose at a time. Falsified by making `take_dose` take everything: the
    /// second draw finds the batch `Used`.
    #[test]
    fn one_bottle_treats_several_patients_then_is_used_up() {
        let mut intakes = AidIntakes::default();
        let id = shelve_one(&mut intakes, "kelotane", 15);
        let dose = chem_sim::Units::whole(5);

        for patient in 1..=3 {
            let drawn = intakes
                .take_dose(id, dose)
                .unwrap_or_else(|error| panic!("patient {patient} got nothing: {error:?}"));
            assert_eq!(drawn.total_volume(), dose);
        }
        assert_eq!(intakes.get(id).unwrap().state, AidState::Used);
        assert_eq!(intakes.take_dose(id, dose), Err(AidError::NotInState));
        assert!(
            intakes.snapshot().is_empty(),
            "an empty bottle is not written back into the save",
        );
    }

    /// Only shelved stock is drawn from. A batch nobody has assessed yet could
    /// be anything, and one waiting to be paid for is still on the counter.
    #[test]
    fn nothing_is_drawn_from_a_batch_that_is_not_on_the_shelf() {
        let (mut intakes, id) = offered();
        let dose = chem_sim::Units::whole(5);
        assert_eq!(intakes.take_dose(id, dose), Err(AidError::NotInState));
        intakes.assess(id, Ok(())).unwrap();
        assert_eq!(intakes.take_dose(id, dose), Err(AidError::NotInState));
    }

    /// Shelving must never let a donation skip its standing. The payout reads
    /// the `Accepted` state, so shelving before it has run would erase the only
    /// state it pays on. Scheduled *before* the payout on purpose — the worst
    /// order — so this holds whatever the chain does. Falsified by dropping the
    /// `consequences_applied` requirement from `shelve_settled`: standing stays 0.
    #[test]
    fn shelving_a_donation_still_pays_its_standing_exactly_once() {
        let mut app = payout_app();
        app.add_systems(Update, shelve_accepted_aid.before(pay_out_aid_outcomes));
        let id = {
            let mut intakes = app.world_mut().resource_mut::<AidIntakes>();
            let id = intakes
                .offer(JobDomain::Medical, provenance(Some("saline")), solution(10))
                .unwrap();
            intakes.assess(id, Ok(())).unwrap();
            id
        };
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(medical_standing(&app), ACCEPTED_STANDING);
        assert_eq!(
            app.world().resource::<AidIntakes>().get(id).unwrap().state,
            AidState::Stored,
        );
    }

    fn locker_app(session: crate::session::SessionKind) -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<AidIntakes>()
            .insert_resource(session);
        app
    }

    /// A locker with the given map id, and one bottle stored in it.
    fn bottle_in_locker(app: &mut App, locker_id: &str, label: Option<&str>) -> Entity {
        let locker = app
            .world_mut()
            .spawn((
                crate::machines::Machine::new(crate::machines::MachineKind::Locker),
                crate::lab::MachineSpotId(locker_id.into()),
            ))
            .id();
        let mut bottle = app.world_mut().spawn((
            crate::containers::Container {
                kind: crate::containers::ContainerKind::Beaker,
                solution: solution(15),
            },
            crate::containers::Stored(locker),
        ));
        if let Some(label) = label {
            bottle.insert(crate::labels::Label(label.into()));
        }
        bottle.id()
    }

    fn wait(app: &mut App, seconds: f32) {
        for _ in 0..(seconds * 4.0).round() as usize {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.25));
            app.update();
        }
    }

    /// Stocking Medical is "leave a labelled bottle in the shared locker". It
    /// waits out the grace first, then goes to the intake for assessment like
    /// any donation.
    ///
    /// Falsified by dropping the grace check: the first assert fails because
    /// the bottle is gone after five seconds.
    #[test]
    fn labelled_bottles_in_shared_storage_are_not_automatically_donated() {
        let mut app = locker_app(crate::session::SessionKind::Career);
        let bottle = bottle_in_locker(&mut app, SHARED_LOCKER_ID, Some("Kelotane"));

        wait(&mut app, 5.0);
        assert!(
            app.world().get_entity(bottle).is_ok(),
            "a bottle can still be taken back for a while",
        );

        wait(&mut app, 30.0);
        let intakes = app.world().resource::<AidIntakes>();
        assert!(intakes.in_intake(JobDomain::Medical).is_none());
        assert!(
            app.world().get_entity(bottle).is_ok(),
            "ordinary storage never donates an item automatically"
        );
    }

    /// The test above is the positive control for all three: same wait, only
    /// the label, the locker or the session differs. Falsified by removing the
    /// label check, the locker-id check, or the career-only run condition.
    #[test]
    fn unlabelled_bottles_the_prep_locker_and_recordings_are_left_alone() {
        let mut app = locker_app(crate::session::SessionKind::Career);
        let unlabelled = bottle_in_locker(&mut app, SHARED_LOCKER_ID, None);
        let prep = bottle_in_locker(&mut app, "locker.main", Some("Kelotane"));
        wait(&mut app, 30.0 + 5.0);
        assert!(app.world().get_entity(unlabelled).is_ok());
        assert!(app.world().get_entity(prep).is_ok());
        assert!(app.world().resource::<AidIntakes>().is_empty());

        let mut recording = locker_app(crate::session::SessionKind::Trailer);
        let staged = bottle_in_locker(&mut recording, SHARED_LOCKER_ID, Some("Kelotane"));
        wait(&mut recording, 30.0 + 5.0);
        assert!(recording.world().get_entity(staged).is_ok());
        assert!(recording.world().resource::<AidIntakes>().is_empty());
    }

    #[test]
    fn loading_a_save_replaces_the_live_state_rather_than_merging_into_it() {
        // `restore` clears first — the same trap `IllicitCustody::restore`
        // avoids. Loading into a session that already has donations must leave
        // the station holding exactly what the save described, not the union.
        // A merge would let a player load an old save to keep a batch the save
        // says they never gave.
        let mut live = AidIntakes::default();
        let mut cargo = provenance(None);
        cargo.domain = JobDomain::Cargo;
        live.offer(JobDomain::Cargo, cargo, solution(9)).unwrap();
        live.offer(JobDomain::Medical, provenance(Some("saline")), solution(4))
            .unwrap();
        assert_eq!(live.len(), 2);

        // The save knows only about Medical's.
        let saved = {
            let (mut other, _) = offered();
            let records = other.snapshot();
            other.clear_intake(JobDomain::Medical);
            records
        };
        live.restore(&saved, Entity::PLACEHOLDER);

        assert_eq!(live.len(), 1, "the Cargo batch was not in the save");
        assert!(live.in_intake(JobDomain::Cargo).is_none());
        assert!(live.in_intake(JobDomain::Medical).is_some());
    }

    #[test]
    fn loading_twice_leaves_one_donation_per_counter() {
        let (intakes, _) = offered();
        let records = intakes.snapshot();

        let mut restored = AidIntakes::default();
        restored.restore(&records, Entity::PLACEHOLDER);
        restored.restore(&records, Entity::PLACEHOLDER);
        assert_eq!(restored.len(), 1);
        assert!(restored.in_intake(JobDomain::Medical).is_some());
    }

    #[test]
    fn a_save_with_two_batches_waiting_restores_both_into_the_box() {
        let record = AidRecord {
            domain: JobDomain::Medical,
            contents: solution(5),
            state: AidState::Accepted,
            claimed_label: None,
            refusal: None,
            offered_at: 0.0,
            consequences_applied: false,

            verified: None,
            contributor_account: None,
            source: None,
            guarded: false,
        };
        let mut intakes = AidIntakes::default();
        intakes.restore(&[record.clone(), record], Entity::PLACEHOLDER);
        assert_eq!(intakes.on_counter(JobDomain::Medical).count(), 2);
    }

    #[test]
    fn a_save_written_before_donations_existed_still_loads() {
        // Every `ProgressSave` field is `#[serde(default)]` so that adding one
        // never costs a player their career. This is that guard for the aid
        // list specifically: an older save has no `department_aid` key at all.
        let records: Vec<AidRecord> = ron::from_str("[]").expect("an empty list parses");
        assert!(records.is_empty());
        let mut intakes = AidIntakes::default();
        assert_eq!(intakes.restore(&records, Entity::PLACEHOLDER), 0);
        assert!(intakes.is_empty());
    }

    #[test]
    fn a_saved_donation_is_written_in_a_stable_order() {
        // `HashMap` iteration is unspecified, so an unsorted snapshot would
        // rewrite the save file on every tick with the same content shuffled —
        // defeating `PersistedProgress`'s change check and churning the disk.
        let mut intakes = AidIntakes::default();
        for (index, domain) in [JobDomain::Service, JobDomain::Cargo, JobDomain::Medical]
            .into_iter()
            .enumerate()
        {
            let mut provenance = provenance(Some("saline"));
            provenance.domain = domain;
            provenance.offered_at = index as f32;
            intakes.offer(domain, provenance, solution(5)).unwrap();
        }
        let first = intakes.snapshot();
        for _ in 0..8 {
            assert_eq!(intakes.snapshot(), first);
        }
        assert_eq!(
            first.iter().map(|r| r.domain).collect::<Vec<_>>(),
            vec![JobDomain::Service, JobDomain::Cargo, JobDomain::Medical],
        );
    }

    #[test]
    fn an_empty_container_is_not_an_offer() {
        let mut intakes = AidIntakes::default();
        assert_eq!(
            intakes.offer(
                JobDomain::Medical,
                provenance(None),
                chem_sim::Solution::unbounded()
            ),
            Err(AidError::Empty),
        );
        assert!(intakes.is_empty());
    }

    #[test]
    fn a_same_frame_double_offer_sends_the_box_once() {
        // Two offers racing on one frame both find the same bottle in the
        // box, because its despawn is deferred. The second must not land.
        let mut app = offer_app();
        spawn_player(&mut app, SPOT);
        for _ in 0..2 {
            send_review(
                &mut app,
                ClientId::Server,
                crate::orders::Department::Medical,
            );
        }
        app.update();
        assert_eq!(app.world().resource::<AidIntakes>().len(), 1);
    }

    /// The box's whole cycle: load several bottles, send them together, stay
    /// shut until a medic has collected them, then open for the next lot.
    ///
    /// Falsified by sending only one bottle per press, by leaving the box open
    /// after sending, or by judging only the oldest batch per visit.
    #[test]
    fn the_box_sends_its_bottles_together_and_stays_shut_until_collected() {
        let mut app = end_to_end_app();
        let (_, first) = spawn_player(&mut app, SPOT);
        let second = load_bottle(&mut app, 5);
        let third = load_bottle(&mut app, 7);
        request_offer(&mut app);
        assert_eq!(
            app.world()
                .resource::<AidIntakes>()
                .on_counter(JobDomain::Medical)
                .count(),
            3,
            "one press sent every bottle in the box",
        );
        for bottle in [first, second, third] {
            assert!(
                app.world().get_entity(bottle).is_ok(),
                "the sealed box still holds the original"
            );
        }
        let intake = intake_box(&mut app);
        app.update();
        assert_eq!(
            app.world()
                .get::<crate::machines::DonationSealed>(intake)
                .map(|sealed| sealed.0.len()),
            Some(3),
            "the box is shut and lists what went",
        );

        // Shut: a bottle that somehow got in is not sent.
        let late = load_bottle(&mut app, 5);
        request_offer(&mut app);
        assert_eq!(app.world().resource::<AidIntakes>().len(), 3);
        assert!(app.world().get_entity(late).is_ok());

        let worker = app.world_mut().spawn_empty().id();
        worker_finishes_assessment(&mut app, worker);
        app.update();
        {
            let intakes = app.world().resource::<AidIntakes>();
            assert_eq!(intakes.shelf(JobDomain::Medical).count(), 3);
            assert!(intakes.in_intake(JobDomain::Medical).is_none());
        }
        assert!(
            app.world()
                .get::<crate::machines::DonationSealed>(intake)
                .is_none(),
            "collected, so the box is open again",
        );
        let first_id = app
            .world()
            .resource::<AidIntakes>()
            .shelf(JobDomain::Medical)
            .next()
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .take_dose(first_id, super::super::medical_stock::DOSE)
            .unwrap();
        request_offer(&mut app);
        assert!(app
            .world()
            .resource::<AidIntakes>()
            .awaiting_collection(JobDomain::Medical));
        assert!(
            app.world().get_entity(late).is_ok(),
            "the second collection has yet to happen"
        );
    }

    #[test]
    fn offering_never_assumes_success() {
        let (intakes, id) = offered();
        let batch = intakes.get(id).unwrap();
        assert_eq!(batch.state, AidState::AwaitingAssessment);
        assert!(!batch.consequences_applied);
        assert!(batch.refusal.is_none());
    }

    #[test]
    fn the_claim_and_the_contents_are_never_reconciled() {
        // The heart of the design: a player labels poison as saline and the
        // batch keeps both facts, unmodified, forever.
        let mut intakes = AidIntakes::default();
        let id = intakes
            .offer(JobDomain::Medical, provenance(Some("saline")), solution(10))
            .unwrap();
        intakes.assess(id, Ok(())).unwrap();
        let batch = intakes.get(id).unwrap();
        assert_eq!(batch.provenance.claimed_label.as_deref(), Some("saline"));
        assert_eq!(
            batch.contents.volume_of(chem_sim::ReagentId(1)),
            chem_sim::Units::whole(10),
            "accepting a claim must not alter the contents",
        );
    }

    #[test]
    fn a_second_worker_cannot_overturn_the_first_verdict() {
        let (mut intakes, id) = offered();
        assert_eq!(intakes.assess(id, Ok(())), Ok(AidState::Accepted));
        assert_eq!(
            intakes.assess(id, Err(AidRefusal::Contraband)),
            Err(AidError::NotInState),
        );
        assert_eq!(intakes.get(id).unwrap().state, AidState::Accepted);
    }

    #[test]
    fn contraband_is_quarantined_rather_than_handed_back() {
        // Returning it would put it straight back in the player's pocket with
        // no record, which is a strictly better outcome than never offering.
        let (mut intakes, id) = offered();
        assert_eq!(
            intakes.assess(id, Err(AidRefusal::Contraband)),
            Ok(AidState::Quarantined),
        );
        assert_eq!(
            intakes.get(id).unwrap().refusal,
            Some(AidRefusal::Contraband)
        );
        assert_eq!(
            intakes.advance(id, AidState::Returned),
            Err(AidError::NotInState)
        );
        assert!(intakes.advance(id, AidState::Disposed).is_ok());
    }

    #[test]
    fn a_quarantine_can_be_cleared_by_inspection() {
        let (mut intakes, id) = offered();
        intakes.assess(id, Err(AidRefusal::Contraband)).unwrap();
        assert!(intakes.advance(id, AidState::Accepted).is_ok());
    }

    #[test]
    fn the_lifecycle_cannot_be_skipped() {
        let (mut intakes, id) = offered();
        // Straight from awaiting to used would let a batch be consumed with no
        // assessment at all.
        assert_eq!(
            intakes.advance(id, AidState::Used),
            Err(AidError::NotInState)
        );
        intakes.assess(id, Ok(())).unwrap();
        assert_eq!(
            intakes.advance(id, AidState::Used),
            Err(AidError::NotInState)
        );
        intakes.advance(id, AidState::Stored).unwrap();
        intakes.advance(id, AidState::ReservedForUse).unwrap();
        intakes.advance(id, AidState::Used).unwrap();
        assert_eq!(
            intakes.advance(id, AidState::Stored),
            Err(AidError::AlreadyFinished),
        );
    }

    #[test]
    fn one_donation_cannot_treat_two_patients() {
        let (mut intakes, id) = offered();
        intakes.assess(id, Ok(())).unwrap();
        intakes.advance(id, AidState::Stored).unwrap();
        intakes.advance(id, AidState::ReservedForUse).unwrap();

        let first = intakes.take_contents(id).unwrap();
        assert_eq!(
            first.volume_of(chem_sim::ReagentId(1)),
            chem_sim::Units::whole(10),
        );
        let second = intakes.take_contents(id).unwrap();
        assert_eq!(
            second.total_volume(),
            chem_sim::Units::ZERO,
            "the batch was already drained",
        );
    }

    #[test]
    fn contents_cannot_be_taken_before_the_batch_is_reserved() {
        let (mut intakes, id) = offered();
        assert_eq!(intakes.take_contents(id), Err(AidError::NotInState));
        intakes.assess(id, Ok(())).unwrap();
        assert_eq!(intakes.take_contents(id), Err(AidError::NotInState));
    }

    #[test]
    fn consequences_are_paid_exactly_once() {
        let (mut intakes, id) = offered();
        assert_eq!(intakes.claim_payout(id), Ok(()));
        assert_eq!(intakes.claim_payout(id), Err(AidError::AlreadyPaid));
    }

    const SPOT: Vec3 = Vec3::new(4.0, 0.0, 4.0);

    fn real_db() -> crate::chem_data::ChemDb {
        crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    fn send_review(app: &mut App, client_id: ClientId, department: crate::orders::Department) {
        app.world_mut()
            .run_system_once(handoff::publish_reviews)
            .unwrap();
        let revision = app
            .world_mut()
            .query::<(&crate::machines::IntakeDepartment, &DonationReview)>()
            .iter(app.world())
            .find_map(|(owner, review)| (owner.0 == department).then_some(review.revision))
            .unwrap_or_default();
        app.world_mut().write_message(FromClient {
            client_id,
            message: OfferAidRequested {
                turn: 0,
                department,
                review: revision,
                cancel: false,
            },
        });
    }

    fn offer_app() -> App {
        let mut app = App::new();
        let mut spots = super::super::jobs::UtilitySpots::default();
        spots.insert(intake_spot(JobDomain::Medical), SPOT, 1);
        app.init_resource::<Time>()
            .init_resource::<AidIntakes>()
            .insert_resource(real_db())
            .insert_resource(spots)
            .add_message::<FromClient<OfferAidRequested>>()
            .add_message::<AidOffered>()
            .add_systems(Update, handle_aid_offers);
        app
    }

    /// Medical's donation box at the intake spot, spawned on first use.
    fn intake_box(app: &mut App) -> Entity {
        department_box(app, crate::orders::Department::Medical, SPOT)
    }

    /// `department`'s donation box, its face half a metre in front of `at`
    /// (where the chemist stands), spawned on first use.
    fn department_box(app: &mut App, department: crate::orders::Department, at: Vec3) -> Entity {
        let existing = app
            .world_mut()
            .query::<(Entity, &crate::machines::IntakeDepartment)>()
            .iter(app.world())
            .find(|(_, owner)| owner.0 == department)
            .map(|(entity, _)| entity);
        existing.unwrap_or_else(|| {
            app.world_mut()
                .spawn((
                    crate::machines::Machine::new(crate::machines::MachineKind::SupplyIntake),
                    crate::machines::IntakeDepartment(department),
                    Transform::from_translation(at - Vec3::Z * 0.5),
                ))
                .id()
        })
    }

    /// Departments collect from behind the wall, within reach of the box but
    /// never at its panel: nothing is sent from there.
    #[test]
    fn a_box_cannot_be_sent_from_behind_its_wall() {
        let mut app = offer_app();
        let (_, bottle) = spawn_player(&mut app, SPOT - Vec3::Z);
        request_offer(&mut app);
        assert!(app.world().resource::<AidIntakes>().is_empty());
        assert!(app.world().get_entity(bottle).is_ok());
    }

    /// A labelled bottle loaded into the donation box.
    fn load_bottle(app: &mut App, units: i32) -> Entity {
        let intake = intake_box(app);
        let mut container = crate::containers::Container {
            kind: crate::containers::ContainerKind::Beaker,
            solution: chem_sim::Solution::unbounded(),
        };
        let _ = container
            .solution
            .add(chem_sim::ReagentId(1), chem_sim::Units::whole(units));
        app.world_mut()
            .spawn((
                container,
                crate::labels::Label("Kelotane".into()),
                crate::containers::Stored(intake),
            ))
            .id()
    }

    /// A chemist at `at`, and a bottle they loaded into the donation box.
    fn spawn_player(app: &mut App, at: Vec3) -> (Entity, Entity) {
        let player = app
            .world_mut()
            .spawn((
                crate::player::Chemist {
                    client: ClientId::Server,
                },
                crate::containers::ActiveHand::default(),
                Transform::from_translation(at),
            ))
            .id();
        (player, load_bottle(app, 20))
    }

    fn request_offer(app: &mut App) {
        send_review(app, ClientId::Server, crate::orders::Department::Medical);
        app.update();
    }

    #[test]
    fn a_valid_offer_moves_the_real_container_into_the_intake() {
        let mut app = offer_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        request_offer(&mut app);

        let intakes = app.world().resource::<AidIntakes>();
        let batch = intakes.in_intake(JobDomain::Medical).expect("it landed");
        assert_eq!(batch.state, AidState::AwaitingAssessment);
        assert_eq!(
            batch.contents.volume_of(chem_sim::ReagentId(1)),
            chem_sim::Units::whole(20),
            "the real contents arrived, not a copy of the claim",
        );
        assert!(
            app.world().get_entity(container).is_ok(),
            "staff have yet to collect the original bottle",
        );
    }

    #[test]
    fn a_player_cannot_donate_from_across_the_station() {
        let mut app = offer_app();
        spawn_player(&mut app, SPOT + Vec3::new(40.0, 0.0, 0.0));
        request_offer(&mut app);
        assert!(app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .is_none());
    }

    #[test]
    fn an_empty_handed_player_donates_nothing() {
        let mut app = offer_app();
        app.world_mut().spawn((
            crate::player::Chemist {
                client: ClientId::Server,
            },
            Transform::from_translation(SPOT),
        ));
        request_offer(&mut app);
        assert!(app.world().resource::<AidIntakes>().is_empty());
    }

    #[test]
    fn a_department_with_no_authored_intake_cannot_receive_aid() {
        // Botany has no spot inserted in this fixture. It must refuse rather
        // than fall back to some other department's counter.
        let mut app = offer_app();
        spawn_player(&mut app, SPOT);
        send_review(
            &mut app,
            ClientId::Server,
            crate::orders::Department::Botany,
        );
        app.update();
        assert!(app.world().resource::<AidIntakes>().is_empty());
    }

    /// Each department's donation is what is loaded in its own box: sending
    /// Botany's never sends the bottle in Medical's, and each box shuts on its
    /// own department's batch only.
    #[test]
    fn a_donation_leaves_only_its_own_departments_box() {
        use crate::orders::Department;
        let mut app = end_to_end_app();
        let botany_at = SPOT + Vec3::X;
        app.world_mut()
            .resource_mut::<super::super::jobs::UtilitySpots>()
            .insert(intake_spot(JobDomain::Botany), botany_at, 1);
        let (_, medical_bottle) = spawn_player(&mut app, SPOT);
        let botany = department_box(&mut app, Department::Botany, botany_at);
        let ammonia = app.world().resource::<crate::chem_data::ChemDb>().reagent("ammonia");
        let fertiliser = app
            .world_mut()
            .spawn((
                crate::containers::Container {
                    kind: crate::containers::ContainerKind::Beaker,
                    solution: {
                        let mut solution = chem_sim::Solution::unbounded();
                        let _ = solution.add(ammonia, chem_sim::Units::whole(10));
                        solution
                    },
                },
                crate::containers::Stored(botany),
            ))
            .id();
        send_review(&mut app, ClientId::Server, Department::Botany);
        app.update();
        app.update();

        let intakes = app.world().resource::<AidIntakes>();
        assert_eq!(intakes.on_counter(JobDomain::Botany).count(), 1);
        assert_eq!(intakes.on_counter(JobDomain::Medical).count(), 0);
        assert_eq!(
            app.world().get::<crate::containers::Stored>(fertiliser).unwrap().0,
            botany,
            "Botany's sealed bottle remains in its original box",
        );
        assert!(app.world().get_entity(medical_bottle).is_ok(), "Medical's stayed");
        let medical = intake_box(&mut app);
        assert!(app.world().get::<crate::machines::DonationSealed>(botany).is_some());
        assert!(app.world().get::<crate::machines::DonationSealed>(medical).is_none());
    }

    #[test]
    fn an_aid_offer_is_not_a_delivery() {
        // The separation the plan insists on. `OfferAidRequested` is its own
        // message; nothing in this app handles `InteractRequested`, so if aid
        // ever gets folded back onto the interact press this fixture stops
        // representing the real path and the offer below stops landing.
        let mut app = offer_app();
        spawn_player(&mut app, SPOT);
        app.world_mut()
            .write_message(crate::interaction::InteractRequested {
                target: Entity::from_bits(1),
            });
        app.update();
        assert!(
            app.world().resource::<AidIntakes>().is_empty(),
            "an interact press must not donate anything",
        );

        request_offer(&mut app);
        assert!(app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .is_some());
    }

    #[test]
    fn the_written_label_is_carried_as_a_claim_alongside_the_real_contents() {
        let mut app = offer_app();
        let (_, container) = spawn_player(&mut app, SPOT);
        app.world_mut()
            .entity_mut(container)
            .insert(crate::labels::Label("Kelotane".into()));
        request_offer(&mut app);

        let intakes = app.world().resource::<AidIntakes>();
        let batch = intakes.in_intake(JobDomain::Medical).unwrap();
        assert_eq!(batch.provenance.claimed_label.as_deref(), Some("Kelotane"));
        assert_eq!(
            batch.contents.volume_of(chem_sim::ReagentId(1)),
            chem_sim::Units::whole(20),
            "the label did not become the contents",
        );
    }

    /// Mirrors the real registration: the two systems are `.chain()`ed, so an
    /// offer and its assessment ticket land on the same frame. An unordered
    /// fixture would pass or fail on system-order luck.
    fn witness_app() -> App {
        let mut app = offer_app();
        app.add_message::<super::super::Stimulus>()
            .add_systems(Update, witness_aid_offers.after(handle_aid_offers));
        app
    }

    fn stimuli(app: &mut App) -> Vec<super::super::Stimulus> {
        let messages = app.world().resource::<Messages<super::super::Stimulus>>();
        let mut cursor = messages.get_cursor();
        cursor.read(messages).copied().collect()
    }

    #[test]
    fn a_handoff_is_something_people_can_witness() {
        // Staff learn about a donation by seeing it happen, not because the
        // station told them. Without this the intake is omniscient.
        let mut app = witness_app();
        let (player, _) = spawn_player(&mut app, SPOT);
        request_offer(&mut app);

        let seen = stimuli(&mut app);
        assert_eq!(seen.len(), 1, "exactly one witnessable event");
        assert_eq!(seen[0].actor, Some(player));
        assert_eq!(seen[0].at, SPOT, "witnessed at the counter, not the player");
    }

    #[test]
    fn a_witness_cannot_tell_an_honest_donation_from_a_covert_one() {
        // Both produce `SuspiciousHandling` and nothing else. A witness learns
        // that a container changed hands, never what was in it — otherwise
        // seeing a handoff would be a free contraband detector.
        let mut app = witness_app();
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);
        let honest = stimuli(&mut app);

        let mut covert_app = witness_app();
        let (_, container) = spawn_player(&mut covert_app, SPOT);
        covert_app
            .world_mut()
            .entity_mut(container)
            .insert(crate::labels::Label("Kelotane".into()));
        covert_app
            .world_mut()
            .get_mut::<crate::containers::Container>(container)
            .unwrap()
            .solution = {
            let mut batch = chem_sim::Solution::unbounded();
            let _ = batch.add(
                real_db().reagent("space_cleaner"),
                chem_sim::Units::whole(20),
            );
            batch
        };
        request_offer(&mut covert_app);
        let covert = stimuli(&mut covert_app);

        assert_eq!(honest.len(), covert.len());
        assert_eq!(honest[0].kind, covert[0].kind);
        assert_eq!(
            honest[0].kind,
            super::super::StimulusKind::SuspiciousHandling,
        );
        assert_eq!(honest[0].strength, covert[0].strength);
    }

    #[test]
    fn a_refused_offer_is_never_witnessed() {
        // Nothing physically happened, so there is nothing to have seen.
        let mut app = witness_app();
        spawn_player(&mut app, SPOT + Vec3::new(40.0, 0.0, 0.0));
        request_offer(&mut app);
        assert!(stimuli(&mut app).is_empty());
    }

    fn ticket_app() -> App {
        let mut app = App::new();
        let mut spots = super::super::jobs::UtilitySpots::default();
        spots.insert(intake_spot(JobDomain::Medical), SPOT, 1);
        app.init_resource::<Time>()
            .init_resource::<AidIntakes>()
            .init_resource::<super::super::jobs::JobBoard>()
            .insert_resource(real_db())
            .insert_resource(spots)
            .add_message::<FromClient<OfferAidRequested>>()
            .add_message::<AidOffered>()
            .add_systems(
                Update,
                (handle_aid_offers, publish_assessment_tickets).chain(),
            );
        app
    }

    /// A box for a department that has run out is collected ahead of its
    /// everyday chores, though still behind any emergency (Routine bucket).
    #[test]
    fn a_box_for_a_department_that_has_run_out_is_collected_sooner() {
        let mut app = ticket_app();
        app.world_mut().spawn(PublicDepartmentStatus {
            supply: StockLevel::Out,
            takes_stock: true,
            ..PublicDepartmentStatus::empty(crate::orders::Department::Medical)
        });
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);
        let ticket = app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .cloned()
            .expect("published");
        assert_eq!(ticket.urgency.get(), OUT_ASSESS_URGENCY);
        assert_eq!(ticket.bucket, super::super::UtilityBucket::Routine);
    }

    #[test]
    fn an_offer_creates_real_work_and_finishing_it_withdraws_the_work() {
        let mut app = ticket_app();
        spawn_player(&mut app, SPOT);
        app.update();
        assert!(
            app.world()
                .resource::<super::super::jobs::JobBoard>()
                .ticket(assess_ticket_id(JobDomain::Medical))
                .is_none(),
            "no donation, no work",
        );

        request_offer(&mut app);
        let board = app.world().resource::<super::super::jobs::JobBoard>();
        let ticket = board
            .ticket(assess_ticket_id(JobDomain::Medical))
            .expect("a donation is work for somebody");
        assert_eq!(ticket.domain, JobDomain::Medical);
        assert_eq!(
            ticket.required_capability,
            super::super::jobs::JobCapability::new("medical.assess_aid"),
        );

        // Judging it takes the work off the board.
        let id = app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .assess(id, Ok(()))
            .unwrap();
        app.update();
        assert!(app
            .world()
            .resource::<super::super::jobs::JobBoard>()
            .ticket(assess_ticket_id(JobDomain::Medical))
            .is_none());
    }

    #[test]
    fn a_waiting_batch_publishes_exactly_one_ticket_however_long_it_waits() {
        let mut app = ticket_app();
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<super::super::jobs::JobBoard>().len(),
            1,
            "a stable ticket id must not republish every frame",
        );
    }

    #[test]
    fn a_worker_already_on_the_job_keeps_it_when_the_batch_is_judged() {
        // Withdrawing a claimed ticket would strand the worker mid-walk with a
        // reservation nobody will ever resolve.
        let mut app = ticket_app();
        spawn_player(&mut app, SPOT);
        request_offer(&mut app);
        let id = assess_ticket_id(JobDomain::Medical);
        let owner = super::super::ReservationOwner {
            agent: Entity::from_bits(7),
            action_instance: 1,
        };
        app.world_mut()
            .resource_mut::<super::super::jobs::JobBoard>()
            .claim(id, owner)
            .unwrap();

        let batch = app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<AidIntakes>()
            .assess(batch, Ok(()))
            .unwrap();
        app.update();

        assert_eq!(
            app.world()
                .resource::<super::super::jobs::JobBoard>()
                .ticket(id)
                .map(|ticket| ticket.state),
            Some(super::super::jobs::JobTicketState::Claimed(owner)),
            "a claimed ticket survives so its worker can resolve it",
        );
    }

    #[test]
    fn an_intake_is_only_freed_by_a_batch_that_is_actually_finished() {
        let (mut intakes, id) = offered();
        assert_eq!(intakes.clear_intake(JobDomain::Medical), None);
        intakes.assess(id, Ok(())).unwrap();
        assert_eq!(
            intakes.clear_intake(JobDomain::Medical),
            None,
            "an accepted batch is still sitting on the counter",
        );
        intakes.advance(id, AidState::Stored).unwrap();
        assert_eq!(intakes.clear_intake(JobDomain::Medical), Some(id));
        assert!(intakes
            .offer(JobDomain::Medical, provenance(None), solution(3))
            .is_ok());
    }
    #[test]
    fn a_deliberate_medical_donation_preserves_verified_contents_and_account() {
        let mut app = offer_app();
        let db = crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let (player, bottle) = spawn_player(&mut app, SPOT);
        let account = crate::net::AccountId::from_bytes([42; 16]);
        app.world_mut()
            .entity_mut(player)
            .insert(crate::player::PlayerAccount(account));
        let mut contents = chem_sim::Solution::unbounded();
        let _ = contents.add(db.reagent("kelotane"), chem_sim::Units::whole(30));
        let report = crate::analysis_reports::AnalysisReport::measure(&contents, &db, 7, 0.0, None);
        app.world_mut().entity_mut(bottle).insert((
            crate::containers::Container {
                kind: crate::containers::ContainerKind::Bottle,
                solution: contents,
            },
            crate::labels::Label("Kelotane".into()),
            crate::analysis_reports::SampleId(7),
            crate::analysis_reports::ClippedReport(report.clone()),
        ));
        app.insert_resource(db);
        request_offer(&mut app);
        let batch = app
            .world()
            .resource::<AidIntakes>()
            .in_intake(JobDomain::Medical)
            .unwrap();
        assert_eq!(batch.contents.total_volume(), chem_sim::Units::whole(30));
        assert_eq!(batch.verified.as_ref(), Some(&report));
        assert_eq!(batch.contributor_account, Some(account));
        let saved = ron::to_string(&app.world().resource::<AidIntakes>().snapshot()).unwrap();
        let records: Vec<AidRecord> = ron::from_str(&saved).unwrap();
        let mut restored = AidIntakes::default();
        restored.restore(&records, Entity::PLACEHOLDER);
        assert_eq!(
            restored
                .in_intake(JobDomain::Medical)
                .unwrap()
                .contributor_account,
            Some(account)
        );
        assert_eq!(
            restored
                .in_intake(JobDomain::Medical)
                .unwrap()
                .verified
                .as_ref(),
            Some(&report)
        );
    }

    #[test]
    fn one_unlabelled_bottle_stays_while_the_labelled_bottle_is_reserved() {
        let mut app = offer_app();
        let (_, labelled) = spawn_player(&mut app, SPOT);
        let bottle = load_bottle(&mut app, 5);
        app.world_mut()
            .entity_mut(bottle)
            .remove::<crate::labels::Label>();
        app.world_mut()
            .run_system_once(handoff::publish_reviews)
            .unwrap();
        let intake = intake_box(&mut app);
        let review = app.world().get::<DonationReview>(intake).unwrap();
        let problem = review
            .bottles
            .iter()
            .find(|line| line.bottle == bottle)
            .unwrap();
        assert_eq!(problem.problem.as_deref(), Some("Treatment label required"));
        request_offer(&mut app);
        assert!(app.world().get_entity(bottle).is_ok());
        assert!(app.world().get_entity(labelled).is_ok());
        assert_eq!(
            app.world()
                .resource::<AidIntakes>()
                .on_counter(JobDomain::Medical)
                .count(),
            1
        );
    }

    #[test]
    fn two_chemists_pressing_donate_together_send_the_box_once() {
        // Both loaded a bottle into the one box. Whoever's press lands first
        // sends both; the second press finds the box already sent.
        let mut app = offer_app();
        let (host, host_bottle) = spawn_player(&mut app, SPOT);
        let (guest, guest_bottle) = spawn_player(&mut app, SPOT);
        let connection = app.world_mut().spawn_empty().id();
        app.world_mut()
            .get_mut::<crate::player::Chemist>(guest)
            .unwrap()
            .client = ClientId::Client(connection);
        for client_id in [ClientId::Server, ClientId::Client(connection)] {
            send_review(&mut app, client_id, crate::orders::Department::Medical);
        }
        app.update();
        let intakes = app.world().resource::<AidIntakes>();
        let contributors: Vec<_> = intakes
            .on_counter(JobDomain::Medical)
            .map(|batch| batch.provenance.contributor)
            .collect();
        assert_eq!(contributors, vec![host, host]);
        assert!(app.world().get_entity(host_bottle).is_ok());
        assert!(app.world().get_entity(guest_bottle).is_ok());
    }

    mod stocking {
        use super::super::super::supply::STOCK_PER_UNIT;
        use super::*;
        use crate::orders::Department;

        /// A store level with room for exactly `units`, whatever the capacity.
        fn room_for(units: f32) -> f32 {
            1.0 - units * STOCK_PER_UNIT
        }

        /// `department`'s box at SPOT with a chemist beside it, its store at
        /// `level`, and the real chemistry loaded.
        fn stocking_app(department: Department, level: f32) -> (App, Entity) {
            let mut app = end_to_end_app();
            let mut supplies = super::super::super::supply::DepartmentSupplies::default();
            supplies.restore(&std::collections::HashMap::from([(department, level)]));
            app.insert_resource(real_db())
                .insert_resource(supplies)
                .init_resource::<crate::knowledge::Knowledge>()
                .add_message::<crate::instability::StabilityEvent>();
            app.world_mut()
                .resource_mut::<super::super::super::jobs::UtilitySpots>()
                .insert(
                    intake_spot(JobDomain::from_department(department)),
                    SPOT + Vec3::Z,
                    1,
                );
            let intake = department_box(&mut app, department, SPOT);
            app.world_mut().spawn((
                crate::player::Chemist {
                    client: ClientId::Server,
                },
                crate::containers::ActiveHand::default(),
                Transform::from_translation(SPOT),
            ));
            (app, intake)
        }

        fn load(app: &mut App, intake: Entity, reagent: &str, units: i32, label: Option<&str>) -> Entity {
            let id = app.world().resource::<crate::chem_data::ChemDb>().reagent(reagent);
            let mut solution = chem_sim::Solution::unbounded();
            let _ = solution.add(id, chem_sim::Units::whole(units));
            let bottle = app
                .world_mut()
                .spawn((
                    crate::containers::Container {
                        kind: crate::containers::ContainerKind::Bottle,
                        solution,
                    },
                    crate::containers::Stored(intake),
                ))
                .id();
            if let Some(label) = label {
                app.world_mut()
                    .entity_mut(bottle)
                    .insert(crate::labels::Label(label.into()));
            }
            bottle
        }

        fn offer(app: &mut App, department: Department) {
            send_review(app, ClientId::Server, department);
            app.update();
        }

        /// Sends the box and has a worker collect it, returning the stability
        /// the verdict cost or earned.
        fn donate_and_collect(
            app: &mut App,
            department: Department,
        ) -> Vec<crate::instability::StabilityEvent> {
            let mut cursor = app
                .world()
                .resource::<Messages<crate::instability::StabilityEvent>>()
                .get_cursor();
            offer(app, department);
            let worker = app.world_mut().spawn_empty().id();
            worker_finishes(app, worker, JobDomain::from_department(department));
            cursor
                .read(app.world().resource::<Messages<crate::instability::StabilityEvent>>())
                .cloned()
                .collect()
        }

        fn level(app: &App, department: Department) -> f32 {
            app.world()
                .resource::<super::super::super::supply::DepartmentSupplies>()
                .level(department)
        }

        fn paid(app: &App, department: Department) -> u32 {
            app.world()
                .resource::<crate::orders::Shift>()
                .paycheck
                .get(department.label())
                .copied()
                .unwrap_or(0)
        }

        fn feedback(app: &App, department: Department) -> Option<String> {
            app.world()
                .resource::<AidIntakes>()
                .feedback
                .get(&JobDomain::from_department(department))
                .cloned()
        }

        fn prove_recipes(app: &mut App, keys: &[&str]) {
            use crate::knowledge::Knowledge;
            app.world_mut()
                .resource_scope(|world, mut knowledge: Mut<Knowledge>| {
                    let db = world.resource::<crate::chem_data::ChemDb>();
                    for key in keys {
                        knowledge.learn(db.reactions.find(key).unwrap().id);
                        knowledge.mastery.made_recipes.insert((*key).into());
                    }
                });
        }

        fn mastery(app: &App, recipe: &str) -> u8 {
            app.world()
                .resource::<crate::knowledge::Knowledge>()
                .mastery
                .progress(recipe)
        }

        #[test]
        fn mastery_awards_ten_for_small_large_and_partially_accepted_donations() {
            for (offered, room, retained) in [(5, 50, 5), (50, 50, 50), (50, 5, 5), (5, 0, 0)] {
                let (mut app, intake) = stocking_app(Department::Service, room_for(room as f32));
                prove_recipes(&mut app, &["space_cleaner"]);
                let bottle = load(&mut app, intake, "space_cleaner", offered, None);
                if retained > 0 {
                    donate_and_collect(&mut app, Department::Service);
                } else {
                    offer(&mut app, Department::Service);
                }
                let remainder = app
                    .world()
                    .get::<crate::containers::Container>(bottle)
                    .map_or(chem_sim::Units::ZERO, |bottle| {
                        bottle.solution.total_volume()
                    });
                assert_eq!(remainder, chem_sim::Units::whole(offered - retained));
                assert_eq!(
                    mastery(&app, "space_cleaner"),
                    if retained > 0 { 10 } else { 0 }
                );
                app.update();
                assert_eq!(
                    mastery(&app, "space_cleaner"),
                    if retained > 0 { 10 } else { 0 }
                );
            }
        }

        #[test]
        fn medical_mastery_credits_each_recipe_once_for_a_box_and_checks_the_label() {
            let (mut app, intake) = stocking_app(Department::Medical, 0.0);
            prove_recipes(&mut app, &["bicaridine", "inaprovaline"]);
            load(&mut app, intake, "bicaridine", 5, Some("Bicaridine"));
            load(&mut app, intake, "bicaridine", 5, Some("Bicaridine"));
            load(&mut app, intake, "bicaridine", 5, Some("Dylovene"));
            donate_and_collect(&mut app, Department::Medical);
            assert_eq!(mastery(&app, "bicaridine"), 10);
            assert_eq!(mastery(&app, "inaprovaline"), 10);

            load(&mut app, intake, "bicaridine", 5, Some("Dylovene"));
            donate_and_collect(&mut app, Department::Medical);
            assert_eq!(mastery(&app, "bicaridine"), 10);
            assert_eq!(mastery(&app, "inaprovaline"), 10);
        }

        /// Falsified by refilling on the claim, by not refilling at all, or by
        /// paying a donation less than the window order it replaces.
        #[test]
        fn fertiliser_goes_into_botanys_tank_and_pays_like_a_delivery() {
            let (mut app, intake) = stocking_app(Department::Botany, 0.2);
            load(&mut app, intake, "ammonia", 10, None);
            let stability = donate_and_collect(&mut app, Department::Botany);

            assert!(
                (level(&app, Department::Botany) - (0.2 + 10.0 * STOCK_PER_UNIT)).abs() < 0.001,
                "10u of fertiliser is 10u in the tank"
            );
            assert!(paid(&app, Department::Botany) > 0, "banked like a delivery");
            assert_eq!(app.world().resource::<crate::orders::Shift>().succeeded, 1);
            assert!(app.world().resource::<crate::knowledge::Knowledge>().research_points > 0);
            assert!(matches!(
                stability[..],
                [crate::instability::StabilityEvent::OrderSucceeded { .. }]
            ));
            assert_eq!(
                app.world()
                    .resource::<AidIntakes>()
                    .on_counter(JobDomain::Botany)
                    .count(),
                0,
                "poured in, so the intake is free again",
            );
            assert!(app.world().get::<crate::machines::DonationSealed>(intake).is_none());
        }

        /// The box and the window stock the tank the same way: what fed it is
        /// what a botanist would swallow from it, and the rest of the bottle
        /// settles in the tank to go out with every feed.
        #[test]
        fn fertiliser_from_the_box_goes_into_the_tank_like_a_window_delivery() {
            let (mut app, intake) = stocking_app(Department::Botany, 0.2);
            app.init_resource::<super::super::super::botany::BotanyWorkState>();
            let db = real_db();
            let mut mixture = chem_sim::Solution::unbounded();
            let _ = mixture.add(db.reagent("ammonia"), chem_sim::Units::whole(10));
            let _ = mixture.add(db.reagent("water"), chem_sim::Units::whole(5));
            app.world_mut().spawn((
                crate::containers::Container {
                    kind: crate::containers::ContainerKind::Bottle,
                    solution: mixture,
                },
                crate::containers::Stored(intake),
            ));
            donate_and_collect(&mut app, Department::Botany);

            let tank = app
                .world()
                .resource::<super::super::super::botany::BotanyWorkState>();
            assert_eq!(tank.fertiliser.as_deref(), Some("ammonia"));
            assert_eq!(
                tank.tank_residue.volume_of(db.reagent("water")),
                chem_sim::Units::whole(5)
            );
            assert!((level(&app, Department::Botany) - (0.2 + 10.0 * STOCK_PER_UNIT)).abs() < 0.001);
        }

        /// One bottle can stock the tank and both shelves: each reagent goes
        /// where its first job is, what a shelf has no room for is poured
        /// away, and the bottle's water settles with the store that took the
        /// most. Falsified by pouring sulfur into the tank, filing sterilizine
        /// (toxic enough to count) as pesticide, or overfilling a shelf.
        #[test]
        fn a_mixed_box_stocks_the_tank_and_each_shelf_with_what_does_its_job() {
            use crate::orders::Remedy;
            use super::super::super::botany::BotanyWorkState;
            let (mut app, intake) = stocking_app(Department::Botany, 0.6);
            app.init_resource::<BotanyWorkState>();
            let db = real_db();
            let mut mixture = chem_sim::Solution::unbounded();
            for (key, units) in [("ammonia", 10), ("sulfur", 30), ("sterilizine", 10), ("water", 5)] {
                let _ = mixture.add(db.reagent(key), chem_sim::Units::whole(units));
            }
            app.world_mut().spawn((
                crate::containers::Container {
                    kind: crate::containers::ContainerKind::Bottle,
                    solution: mixture,
                },
                crate::containers::Stored(intake),
            ));
            donate_and_collect(&mut app, Department::Botany);

            let state = app.world().resource::<BotanyWorkState>();
            assert_eq!(
                state.treatments(Remedy::Pesticide),
                3,
                "one, and 20u of the 30u"
            );
            assert_eq!(state.treatments(Remedy::Sterilant), 1);
            assert!((level(&app, Department::Botany) - (0.6 + 6.67 * STOCK_PER_UNIT)).abs() < 0.001);
            assert!(state.tank_residue.volume_of(db.reagent("sulfur")).raw() == 0);
            assert!(state.shelves[&Remedy::Pesticide]
                .residue
                .volume_of(db.reagent("water"))
                .is_positive());
            assert_eq!(
                feedback(&app, Department::Botany).as_deref(),
                Some("Shelved Fertiliser 6.67u · Sterilant 6.66u · Pesticide 20u.")
            );
        }

        #[test]
        fn a_non_medical_label_does_not_make_water_useful_stock() {
            let (mut app, intake) = stocking_app(Department::Botany, 0.2);
            let water = load(&mut app, intake, "water", 10, Some("Fertiliser"));
            offer(&mut app, Department::Botany);
            assert!(app.world().get_entity(water).is_ok());
            assert_eq!(
                feedback(&app, Department::Botany).as_deref(),
                Some("No eligible stock category")
            );
            assert_eq!(paid(&app, Department::Botany), 0);
            assert!(app.world().resource::<AidIntakes>().is_empty());
        }

        /// Quitting with a box sent but not yet collected: the reload keeps it
        /// shut, the collection pays once, and later frames pay nothing more.
        #[test]
        fn a_pickup_pending_at_a_save_survives_the_reload_and_pays_once() {
            use crate::analysis_reports::SampleId;
            use crate::machines::DonationSlot;

            let (mut app, intake) = stocking_app(Department::Botany, room_for(5.0));
            let bottle = load(&mut app, intake, "ammonia", 12, None);
            app.world_mut().entity_mut(bottle).insert(DonationSlot(2));
            offer(&mut app, Department::Botany);
            let saved = app.world().resource::<AidIntakes>().snapshot();
            assert_eq!(saved.len(), 1);
            let saved = ron::to_string(&saved).unwrap();
            let sample = *app.world().get::<SampleId>(bottle).unwrap();

            let (mut app, intake) = stocking_app(Department::Botany, room_for(5.0));
            let contributor = app.world_mut().spawn_empty().id();
            let restored = load(&mut app, intake, "ammonia", 12, None);
            assert_ne!(restored, bottle);
            app.world_mut().entity_mut(restored).insert((sample, DonationSlot(2)));
            let saved: Vec<AidRecord> = ron::from_str(&saved).unwrap();
            app.world_mut()
                .resource_mut::<AidIntakes>()
                .restore(&saved, contributor);
            app.update();
            assert!(
                app.world().get::<crate::machines::DonationSealed>(intake).is_some(),
                "still waiting for Botany after the reload",
            );
            let worker = app.world_mut().spawn_empty().id();
            worker_finishes(&mut app, worker, JobDomain::Botany);
            let banked = paid(&app, Department::Botany);
            assert!(banked > 0);
            assert!((level(&app, Department::Botany) - 1.0).abs() < 0.001);
            let remainder = app.world().get::<crate::containers::Container>(restored).unwrap();
            assert_eq!(remainder.solution.total_volume(), chem_sim::Units::whole(7));
            assert_eq!(app.world().get::<DonationSlot>(restored), Some(&DonationSlot(2)));

            let settled = app.world().resource::<AidIntakes>().snapshot();
            let settled: Vec<AidRecord> = ron::from_str(&ron::to_string(&settled).unwrap()).unwrap();
            app.world_mut().resource_mut::<AidIntakes>().restore(&settled, contributor);
            for _ in 0..3 {
                app.update();
            }
            assert_eq!(paid(&app, Department::Botany), banked);
            assert!((level(&app, Department::Botany) - 1.0).abs() < 0.001);
        }

        /// A box is judged as one handoff: room goes to the bottles in the
        /// order they were loaded, a refused bottle costs its own standing,
        /// and the whole visit counts as one delivery for the station.
        #[test]
        fn a_mixed_box_fills_in_loading_order_and_counts_as_one_handoff() {
            let (mut app, intake) = stocking_app(Department::Botany, room_for(20.0));
            load(&mut app, intake, "ammonia", 10, None);
            load(&mut app, intake, "water", 10, None);
            load(&mut app, intake, "ammonia", 10, None);
            offer(&mut app, Department::Botany);
            // Botany topped the tank up some other way before collecting.
            app.world_mut()
                .resource_mut::<super::super::super::supply::DepartmentSupplies>()
                .refill(Department::Botany, 5.0 * STOCK_PER_UNIT);
            let worker = app.world_mut().spawn_empty().id();
            let mut cursor = app
                .world()
                .resource::<Messages<crate::instability::StabilityEvent>>()
                .get_cursor();
            worker_finishes(&mut app, worker, JobDomain::Botany);
            let stability: Vec<_> = cursor
                .read(app.world().resource::<Messages<crate::instability::StabilityEvent>>())
                .cloned()
                .collect();

            assert!((level(&app, Department::Botany) - 1.0).abs() < 0.001);
            let db = real_db();
            let ammonia = db.reagent("ammonia");
            let full = crate::orders::delivery_pay(
                db.synthesis_steps().get(&ammonia).copied().unwrap_or(0),
                db.reagents.get(ammonia).potency,
                1.0,
            ) as f32;
            assert_eq!(
                paid(&app, Department::Botany),
                full.round() as u32 + (full * 0.5).round() as u32,
                "10u, then the 5u there was room for",
            );
            assert_eq!(
                app.world()
                    .resource::<crate::orders::Shift>()
                    .standing(Department::Botany),
                ACCEPTED_STANDING,
            );
            assert!(matches!(
                stability[..],
                [crate::instability::StabilityEvent::OrderSucceeded { .. }]
            ));
            assert_eq!(app.world().resource::<crate::orders::Shift>().succeeded, 1);
        }

        #[test]
        fn a_stale_capacity_review_leaves_the_bottle_untouched() {
            let (mut app, intake) = stocking_app(Department::Botany, 0.8);
            let bottle = load(&mut app, intake, "ammonia", 12, None);
            send_review(&mut app, ClientId::Server, Department::Botany);
            app.world_mut()
                .resource_mut::<super::super::super::DepartmentSupplies>()
                .restore(&std::collections::HashMap::from([(
                    Department::Botany,
                    0.92,
                )]));
            app.update();
            assert!(app.world().resource::<AidIntakes>().is_empty());
            assert_eq!(
                app.world()
                    .get::<crate::containers::Container>(bottle)
                    .unwrap()
                    .solution
                    .total_volume(),
                chem_sim::Units::whole(12)
            );
            assert_eq!(
                feedback(&app, Department::Botany).as_deref(),
                Some("Capacity or contents changed. Review updated quantities.")
            );
        }

        #[test]
        fn cancellation_releases_the_guarded_portion_and_reopens_the_original() {
            let (mut app, intake) = stocking_app(Department::Botany, 0.8);
            let bottle = load(&mut app, intake, "ammonia", 12, None);
            offer(&mut app, Department::Botany);
            let reserved = app
                .world()
                .resource::<AidIntakes>()
                .in_intake(JobDomain::Botany)
                .unwrap();
            let review = reserved.source.unwrap().review;
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: OfferAidRequested {
                    turn: 0,
                    department: Department::Botany,
                    review,
                    cancel: true,
                },
            });
            app.update();
            assert!(!app
                .world()
                .resource::<AidIntakes>()
                .awaiting_collection(JobDomain::Botany));
            assert!(app
                .world()
                .get::<crate::machines::DonationSealed>(intake)
                .is_none());
            assert_eq!(
                app.world()
                    .get::<crate::containers::Container>(bottle)
                    .unwrap()
                    .solution
                    .total_volume(),
                chem_sim::Units::whole(12)
            );
        }

        #[test]
        fn the_tightest_category_limits_a_mixed_bottle_proportionally() {
            use crate::orders::Remedy::{EquipmentLubricant, PackingFoam};
            let db = real_db();
            let mut bottle = chem_sim::Solution::unbounded();
            let foam = db.reagent("chemical_foam");
            let lubricant = db.reagent("glycerol");
            let _ = bottle.add(foam, chem_sim::Units::whole(6));
            let _ = bottle.add(lubricant, chem_sim::Units::whole(6));
            let mut room = handoff::ShelfRoom::from([
                (PackingFoam, chem_sim::Units::whole(2)),
                (EquipmentLubricant, chem_sim::Units::whole(8)),
            ]);
            let fit = handoff::fit_bottle(
                Department::Cargo,
                &bottle,
                None,
                bottle.total_volume(),
                &mut room,
                &db,
            );
            assert_eq!(fit.portion.volume_of(foam), chem_sim::Units::whole(2));
            assert_eq!(fit.portion.volume_of(lubricant), chem_sim::Units::whole(2));
            assert_eq!(room[&PackingFoam], chem_sim::Units::ZERO);
            assert_eq!(room[&EquipmentLubricant], chem_sim::Units::whole(6));
        }

        #[test]
        fn a_shared_medical_dose_fills_every_class_with_room() {
            use crate::orders::{Need, Remedy};
            let db = real_db();
            let mut bottle = chem_sim::Solution::unbounded();
            let _ = bottle.add(db.reagent("tricordrazine"), chem_sim::Units::whole(22));
            let mut room: handoff::ShelfRoom =
                crate::utility_ai::stock_classes(Department::Medical)
                    .iter()
                    .map(|&class| (class, chem_sim::Units::whole(10)))
                    .collect();
            room.insert(Remedy::Stock(Need::Burns), chem_sim::Units::ZERO);
            room.insert(Remedy::Stock(Need::Bleeding), chem_sim::Units::whole(20));
            let fit = handoff::fit_bottle(
                Department::Medical,
                &bottle,
                Some("Tricordrazine"),
                bottle.total_volume(),
                &mut room,
                &db,
            );
            assert_eq!(fit.problem, None, "a full Burns shelf does not turn it away");
            assert_eq!(
                fit.portion.total_volume(),
                chem_sim::Units::whole(20),
                "whole doses up to the roomiest class"
            );
            assert_eq!(room[&Remedy::Stock(Need::Burns)], chem_sim::Units::ZERO);
            assert_eq!(room[&Remedy::Stock(Need::Bleeding)], chem_sim::Units::ZERO);
            assert_eq!(room[&Remedy::Stock(Need::Breathing)], chem_sim::Units::ZERO);
        }

        #[test]
        fn a_partial_medical_bottle_leaves_no_room_for_another_dose() {
            use crate::orders::{Need, Remedy};
            let db = real_db();
            let mut intakes = AidIntakes::default();
            shelve_one(&mut intakes, "Kelotane", 26);
            let mut room = handoff::shelf_room(Department::Medical, &intakes, None, None, None, true, &db);
            assert_eq!(room[&Remedy::Stock(Need::Burns)], chem_sim::Units::whole(4));
            let mut bottle = chem_sim::Solution::unbounded();
            let _ = bottle.add(db.reagent("kelotane"), chem_sim::Units::whole(5));
            let fit = handoff::fit_bottle(
                Department::Medical,
                &bottle,
                Some("Kelotane"),
                bottle.total_volume(),
                &mut room,
                &db,
            );
            assert!(fit.portion.is_empty());
        }

        #[test]
        fn a_remainder_keeps_its_slot_when_the_bottle_before_it_empties() {
            use crate::machines::DonationSlot;
            let (mut app, intake) = stocking_app(Department::Botany, room_for(5.0));
            let full = load(&mut app, intake, "ammonia", 2, None);
            let partial = load(&mut app, intake, "ammonia", 8, None);
            app.world_mut().entity_mut(full).insert(DonationSlot(0));
            app.world_mut().entity_mut(partial).insert(DonationSlot(1));

            donate_and_collect(&mut app, Department::Botany);

            assert!(app.world().get_entity(full).is_err());
            assert_eq!(app.world().get::<DonationSlot>(partial), Some(&DonationSlot(1)));
            assert_eq!(
                app.world().get::<crate::containers::Container>(partial).unwrap().solution.total_volume(),
                chem_sim::Units::whole(5)
            );
        }

        #[test]
        fn an_overfull_box_takes_five_units_and_keeps_the_original_bottle() {
            let (mut app, intake) = stocking_app(Department::Botany, room_for(5.0));
            let bottle = load(&mut app, intake, "ammonia", 12, None);
            app.world_mut()
                .run_system_once(handoff::publish_reviews)
                .unwrap();
            let line = &app.world().get::<DonationReview>(intake).unwrap().bottles[0];
            assert_eq!(
                (line.take, line.keep),
                (chem_sim::Units::whole(5), chem_sim::Units::whole(7))
            );
            donate_and_collect(&mut app, Department::Botany);
            assert_eq!(
                app.world()
                    .get::<crate::containers::Container>(bottle)
                    .unwrap()
                    .solution
                    .total_volume(),
                chem_sim::Units::whole(7)
            );
            assert_eq!(
                app.world()
                    .get::<crate::containers::Stored>(bottle)
                    .unwrap()
                    .0,
                intake
            );
            assert!((level(&app, Department::Botany) - 1.0).abs() < 0.001);
            let db = real_db();
            let ammonia = db.reagent("ammonia");
            let full = crate::orders::delivery_pay(
                db.synthesis_steps().get(&ammonia).copied().unwrap_or(0),
                db.reagents.get(ammonia).potency,
                1.0,
            ) as f32;
            assert_eq!(paid(&app, Department::Botany), (full * 0.5).round() as u32, "the 5u that fit");
            assert_eq!(
                feedback(&app, Department::Botany).as_deref(),
                Some("Shelved Fertiliser 5u.")
            );
        }

        #[test]
        fn medical_checks_all_bottles_against_the_same_reserved_dose_budget() {
            let (mut app, intake) = stocking_app(Department::Medical, 1.0);
            {
                let mut intakes = app.world_mut().resource_mut::<AidIntakes>();
                shelve_one(&mut intakes, "Kelotane", 10);
            }
            let mut incoming = super::super::super::medical_stock::MedicalIncoming::default();
            incoming
                .carried
                .insert(crate::orders::Need::Burns, chem_sim::Units::whole(5));
            app.insert_resource(incoming);
            // Two on the shelf and one on its way leaves room for three.
            let bottles: Vec<_> = (0..3)
                .map(|_| load(&mut app, intake, "kelotane", 10, Some("Kelotane")))
                .collect();
            donate_and_collect(&mut app, Department::Medical);
            let remaining: chem_sim::Units = bottles
                .iter()
                .filter_map(|bottle| app.world().get::<crate::containers::Container>(*bottle))
                .map(|bottle| bottle.solution.total_volume())
                .sum();
            assert_eq!(remaining, chem_sim::Units::whole(15));

            let intakes = app.world().resource::<AidIntakes>();
            let burns = super::super::super::medical::shelf_readiness(intakes, &real_db())
                .into_iter()
                .find(|reading| reading.injury == "Burns")
                .unwrap();
            assert_eq!(burns.doses, 5, "the shelf's two, then 2 and 1 more");
            assert_eq!(intakes.shelf(JobDomain::Medical).count(), 3, "no empty bottle shelved");
            assert_eq!(
                feedback(&app, Department::Medical).as_deref(),
                Some("Shelved Burns 15u.")
            );
        }

        /// One pull submits every loaded box at once, wherever the boxes are,
        /// without opening any of them; an empty box stays open. A lever out
        /// of the puller's reach does nothing.
        #[test]
        fn the_donation_lever_submits_every_loaded_box() {
            let (mut app, botany) = stocking_app(Department::Botany, room_for(10.0));
            let medical = department_box(&mut app, Department::Medical, SPOT + Vec3::X * 8.0);
            let security = department_box(&mut app, Department::Security, SPOT - Vec3::X * 8.0);
            app.world_mut()
                .resource_mut::<super::super::super::jobs::UtilitySpots>()
                .insert(intake_spot(JobDomain::Security), SPOT - Vec3::X * 8.0, 1);
            load(&mut app, botany, "ammonia", 10, None);
            load(&mut app, medical, "kelotane", 10, Some("Kelotane"));
            let pull = |app: &mut App, at: Vec3| {
                let lever = app
                    .world_mut()
                    .spawn((handoff::DonationLever::default(), Transform::from_translation(at)))
                    .id();
                app.world_mut().write_message(FromClient {
                    client_id: ClientId::Server,
                    message: crate::interaction::InteractRequested { target: lever },
                });
                app.update();
                lever
            };

            pull(&mut app, SPOT + Vec3::X * 10.0);
            assert!(app.world().resource::<AidIntakes>().is_empty(), "out of reach");

            let lever = pull(&mut app, SPOT + Vec3::X);
            assert_eq!(app.world().get::<handoff::DonationLever>(lever).unwrap().pulls, 1);
            let intakes = app.world().resource::<AidIntakes>();
            assert!(intakes.awaiting_collection(JobDomain::Botany));
            assert!(intakes.awaiting_collection(JobDomain::Medical));
            assert!(!intakes.awaiting_collection(JobDomain::Security));
            for (sent, sealed) in [(botany, true), (medical, true), (security, false)] {
                assert_eq!(
                    app.world().get::<crate::machines::DonationSealed>(sent).is_some(),
                    sealed
                );
            }
            assert_eq!(feedback(&app, Department::Security), None);
        }

        #[test]
        fn a_full_store_turns_the_box_away_before_anyone_walks_over() {
            let (mut app, intake) = stocking_app(Department::Botany, 1.0);
            let bottle = load(&mut app, intake, "ammonia", 10, None);
            offer(&mut app, Department::Botany);
            assert!(app.world().resource::<AidIntakes>().is_empty());
            assert!(app.world().get_entity(bottle).is_ok(), "still in the box");
            assert_eq!(
                feedback(&app, Department::Botany).as_deref(),
                Some("Fertiliser at capacity")
            );
        }

        #[test]
        fn a_department_leaves_a_bottle_that_matches_none_of_its_stock() {
            let (mut app, intake) = stocking_app(Department::Cargo, 0.2);
            load(&mut app, intake, "ammonia", 10, None);
            offer(&mut app, Department::Cargo);
            assert!(app.world().resource::<AidIntakes>().is_empty());
            assert_eq!(
                feedback(&app, Department::Cargo).as_deref(),
                Some("No eligible stock category")
            );
        }

        /// Medical judges the claim, so a lie is still accepted and still
        /// earns the standing. What it can never earn is the pay, which comes
        /// from what is really in the bottle.
        #[test]
        fn medical_pays_for_real_medicine_and_never_for_a_believed_lie() {
            let (mut app, intake) = stocking_app(Department::Medical, 1.0);
            load(&mut app, intake, "kelotane", 10, Some("Kelotane"));
            donate_and_collect(&mut app, Department::Medical);
            let honest = paid(&app, Department::Medical);
            assert!(honest > 0);

            load(&mut app, intake, "water", 10, Some("Kelotane"));
            donate_and_collect(&mut app, Department::Medical);
            assert_eq!(paid(&app, Department::Medical), honest, "the lie pays nothing");
            assert_eq!(
                app.world()
                    .resource::<crate::orders::Shift>()
                    .standing(Department::Medical),
                2 * ACCEPTED_STANDING,
                "but Medical believed it",
            );
        }

        #[test]
        fn medicals_shelf_turns_away_a_class_it_has_enough_of() {
            let (mut app, intake) = stocking_app(Department::Medical, 1.0);
            {
                let mut intakes = app.world_mut().resource_mut::<AidIntakes>();
                shelve_one(&mut intakes, "Kelotane", 30);
            }
            let bottle = load(&mut app, intake, "kelotane", 30, Some("Kelotane"));
            offer(&mut app, Department::Medical);
            assert!(app.world().get_entity(bottle).is_ok(), "still in the box");
            assert_eq!(
                feedback(&app, Department::Medical).as_deref(),
                Some("Burns at capacity")
            );
        }
    }
}
