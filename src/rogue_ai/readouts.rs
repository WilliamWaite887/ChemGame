//! What each department's terminal shows: a themed, purely informational
//! readout in place of the lab terminal's recipe advisory.
//!
//! Every readout reads state the department already keeps. While JOYEUSE
//! drifts, one line of it may be wrong, the same tell its status readout has.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use rand::prelude::*;

use crate::crew::CrewMember;
use crate::orders::{Department, Order};
use crate::utility_ai::{
    BotanyPlotState, ConditionReason, DepartmentCondition, EngineeringAssetState,
    MedicalCaseStatus, PublicDepartmentStatus,
};

/// The department state the readouts draw on. Its own parameter, so the
/// console's bundle stays under the system parameter cap.
#[derive(SystemParam)]
pub(super) struct DepartmentData<'w, 's> {
    medical: Option<Res<'w, crate::utility_ai::MedicalCaseLedger>>,
    engineering: Option<Res<'w, crate::utility_ai::EngineeringWorkState>>,
    botany: Option<Res<'w, crate::utility_ai::BotanyWorkState>>,
    service: Option<Res<'w, crate::utility_ai::ServiceWorkState>>,
    cargo: Option<Res<'w, crate::utility_ai::CargoWorkState>>,
    security: Option<Res<'w, crate::security_case::SecurityCaseSummary>>,
    stability: Option<Res<'w, crate::instability::StationStability>>,
    shift: Option<Res<'w, crate::orders::Shift>>,
    produce: Option<Res<'w, crate::produce::ProduceCatalog>>,
    db: Option<Res<'w, crate::chem_data::ChemDb>>,
    names: Query<'w, 's, &'static CrewMember>,
    down: Query<'w, 's, (&'static CrewMember, &'static crate::body::Body)>,
    statuses: Query<'w, 's, &'static PublicDepartmentStatus>,
    orders: Query<
        'w,
        's,
        (&'static CrewMember, &'static Order),
        With<crate::order_intake::AcceptedOrder>,
    >,
    waiting: Query<'w, 's, (), With<crate::order_intake::AwaitingConversation>>,
}

/// The button that opens a department's readout.
pub(super) fn label(department: Department) -> &'static str {
    match department {
        Department::Medical => "Patient board",
        Department::Security => "Security report",
        Department::Engineering => "Systems board",
        Department::Cargo => "Freight manifest",
        Department::Service => "Galley report",
        Department::Botany => "Grow plots",
        Department::Bridge => "Command overview",
    }
}

fn percent(value: f32) -> String {
    format!("{:.0}%", (value * 100.0).clamp(0.0, 100.0))
}

/// "medical.bed.1" reads as "bed 1".
fn bed(spot: &str) -> String {
    spot.rsplit('.')
        .next()
        .map_or_else(|| spot.to_string(), |n| format!("bed {n}"))
}

impl DepartmentData<'_, '_> {
    /// The department's public condition, as its own staff would put it.
    fn condition(&self, department: Department) -> Option<String> {
        let status = self.statuses.iter().find(|s| s.department == department)?;
        let condition = match status.condition {
            DepartmentCondition::OnSchedule => "on schedule",
            DepartmentCondition::Busy => "busy",
            DepartmentCondition::Strained => "strained",
            DepartmentCondition::Backlogged => "backlogged",
            DepartmentCondition::Emergency => "EMERGENCY",
        };
        let reason = match status.reason {
            ConditionReason::ActiveIncident { count } => format!("{count} active incident(s)"),
            ConditionReason::QueuedWork { count } => format!("{count} job(s) waiting"),
            ConditionReason::AllWorkersEngaged { count } => {
                format!("all hands busy, {count} job(s) waiting")
            }
            ConditionReason::NoAvailableWorkers => "nobody free to work".into(),
            ConditionReason::WorkInProgress { count } => format!("{count} job(s) in hand"),
        };
        Some(format!(
            "Condition: {condition}, {reason}. Staff present {}/{}.",
            status.workers_present, status.workers_total
        ))
    }

    /// The readout for `department`. With `wrong`, one line of it is not true.
    pub(super) fn readout(
        &self,
        department: Department,
        wrong: bool,
        rng: &mut impl Rng,
    ) -> String {
        let mut lines: Vec<String> = vec![label(department).to_uppercase()];
        lines.extend(self.condition(department));
        let mut body = match department {
            Department::Medical => self.medical(),
            Department::Security => self.security(),
            Department::Engineering => self.engineering(),
            Department::Cargo => self.cargo(),
            Department::Service => self.service(),
            Department::Botany => self.botany(),
            Department::Bridge => self.bridge(),
        };
        if wrong && !body.is_empty() {
            // One entry reads as if nothing were wrong with it.
            let index = rng.random_range(0..body.len());
            body[index] = nominal(&body[index]);
        }
        lines.extend(body);
        lines.join("\n")
    }

    fn medical(&self) -> Vec<String> {
        let Some(ledger) = self.medical.as_deref() else {
            return vec!["Case board offline.".into()];
        };
        let cases: Vec<String> = ledger
            .active()
            .map(|case| {
                let name = self
                    .names
                    .get(case.patient)
                    .map_or("Unidentified crew", |m| m.name.as_str());
                let status = match &case.status {
                    MedicalCaseStatus::AwaitingResponder => "awaiting a responder".to_string(),
                    MedicalCaseStatus::Transporting { bed: to, .. } => {
                        format!("being moved to {}", bed(to))
                    }
                    MedicalCaseStatus::Admitted { bed: at } => format!("admitted, {}", bed(at)),
                    MedicalCaseStatus::NeedsTreatment => "needs treatment".into(),
                    MedicalCaseStatus::TreatmentRequested { .. } => {
                        "treatment requested from Chemistry".into()
                    }
                    MedicalCaseStatus::RecoveringFromTreatment { .. } => "recovering".into(),
                    MedicalCaseStatus::Escalated => "ESCALATED".into(),
                    MedicalCaseStatus::Resolved => "discharged".into(),
                };
                format!(
                    "{name}: {:?}, severity {}, {status}.",
                    case.kind,
                    percent(case.severity.get())
                )
            })
            .collect();
        if cases.is_empty() {
            vec!["No open cases.".into()]
        } else {
            cases
        }
    }

    fn security(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.security.as_deref() {
            Some(summary) if summary.case.is_some() && !summary.text.trim().is_empty() => {
                out.push(format!("Open case: {}", summary.text.trim()));
            }
            _ => out.push("No open case.".into()),
        }
        let down: Vec<&str> = self
            .down
            .iter()
            .filter(|(_, body)| body.0.collapsed)
            .map(|(member, _)| member.name.as_str())
            .collect();
        if down.is_empty() {
            out.push("No crew reported down.".into());
        } else {
            out.push(format!("Crew down: {}.", down.join(", ")));
        }
        out
    }

    fn engineering(&self) -> Vec<String> {
        let Some(state) = self.engineering.as_deref() else {
            return vec!["Systems board offline.".into()];
        };
        let mut out: Vec<String> = state
            .assets
            .iter()
            .map(|asset| {
                let name = asset.id.rsplit('.').next().unwrap_or(&asset.id);
                let reading = match asset.state {
                    EngineeringAssetState::InspectionDue => "inspection due".to_string(),
                    EngineeringAssetState::MaintenanceDue => "maintenance due".into(),
                    EngineeringAssetState::CoolantCheckDue => "coolant check due".into(),
                    EngineeringAssetState::PowerCheckDue => "power check due".into(),
                    EngineeringAssetState::AirHandlerDue => "service due".into(),
                    EngineeringAssetState::Operational => "operational".into(),
                    EngineeringAssetState::AwaitingSupply => "FOULED, waiting on Chemistry".into(),
                    EngineeringAssetState::AwaitingRemedy { .. } => {
                        "FAULT, waiting on Chemistry".into()
                    }
                    EngineeringAssetState::Faulted { severity, .. } => {
                        format!("FAULT, severity {}", percent(severity.get()))
                    }
                };
                format!("{}: {reading}.", capitalize(name))
            })
            .collect();
        out.push(format!(
            "Next maintenance cycle in {} min. Faults cleared this shift: {}.",
            (state.maintenance_in / 60.0).ceil() as u32,
            state.resolved_faults
        ));
        out
    }

    fn cargo(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(cargo) = self.cargo.as_deref() {
            out.push(format!(
                "Freight: {} awaiting manifest, {} manifested, {} weighed, {} sorted, {} dispatched.",
                cargo.unmanifested, cargo.manifested, cargo.weighed, cargo.sorted, cargo.processed
            ));
            out.push(format!(
                "Requisitions open: {}. Cleared: {}.",
                cargo.open_requisitions, cargo.cleared_requisitions
            ));
        }
        out.push(format!(
            "Visitors waiting at the Chemistry windows: {}.",
            self.waiting.iter().count()
        ));
        for (member, order) in &self.orders {
            let reagent = self.db.as_deref().map_or_else(
                || "chemistry".to_string(),
                |db| db.reagents.get(order.reagent).name.clone(),
            );
            let left = (order.patience - order.waited).max(0.0);
            out.push(format!(
                "Accepted for {}: {:.0}u {reagent}, {} min left.",
                member.name,
                order.amount.as_f32(),
                (left / 60.0).ceil() as u32
            ));
        }
        out
    }

    fn service(&self) -> Vec<String> {
        let Some(state) = self.service.as_deref() else {
            return vec!["Galley board offline.".into()];
        };
        vec![
            format!(
                "Pantry: {} ingredient lot(s). Batches on the go: {}.",
                state.pantry_lots(),
                state.active_batches
            ),
            format!(
                "This shift: {} prepared, {} served, {} hosted, {} cleared away.",
                state.batches_prepared,
                state.batches_served,
                state.batches_hosted,
                state.batches_cleaned
            ),
        ]
    }

    fn botany(&self) -> Vec<String> {
        let Some(state) = self.botany.as_deref() else {
            return vec!["Plot monitors offline.".into()];
        };
        let mut out: Vec<String> = state
            .plots
            .iter()
            .map(|plot| {
                let kind = self
                    .produce
                    .as_deref()
                    .and_then(|catalog| catalog.iter().find(|kind| kind.id == plot.crop));
                let crop = kind.map_or("Crop", |kind| kind.name.as_str());
                let mut reading = match plot.state {
                    BotanyPlotState::Growing => {
                        format!("growing {:.0}%", plot.growth * 100.0)
                    }
                    BotanyPlotState::Ripe => "ripe for harvest".into(),
                    BotanyPlotState::Harvested => "harvested, awaiting processing".into(),
                    BotanyPlotState::Fallow => "resting".into(),
                    BotanyPlotState::Quarantined => "QUARANTINED".into(),
                };
                if plot.state == BotanyPlotState::Growing {
                    if plot.dry() {
                        reading.push_str(", dry");
                    }
                    if plot.starved() {
                        reading.push_str(", starved");
                    }
                }
                let hazard = if kind.is_some_and(|kind| kind.hazardous) {
                    " (handle with care)"
                } else {
                    ""
                };
                format!("{crop}: {reading}{hazard}.")
            })
            .collect();
        out.push(format!(
            "Batches completed this shift: {}.",
            state.completed_batches
        ));
        out
    }

    fn bridge(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(stability) = self.stability.as_deref() {
            out.push(format!("Station stability: {:?}.", stability.band));
        }
        for department in Department::ALL {
            let standing = self
                .shift
                .as_deref()
                .map_or(0, |shift| shift.standing(department));
            let condition = self
                .statuses
                .iter()
                .find(|status| status.department == department)
                .map_or("no report".to_string(), |status| {
                    format!("{:?}", status.condition)
                });
            out.push(format!(
                "{department:?}: {condition}, standing {standing:+}."
            ));
        }
        out
    }
}

pub(super) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// The same entry, reported as if all were well: the drift's tell.
fn nominal(line: &str) -> String {
    let Some((subject, _)) = line.split_once(':') else {
        return line.to_string();
    };
    format!("{subject}: nominal.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_line_reads_as_nominal() {
        assert_eq!(
            nominal("Generator: FAULT, severity 60%."),
            "Generator: nominal."
        );
        assert_eq!(nominal("No open cases."), "No open cases.");
        assert_eq!(bed("medical.bed.2"), "bed 2");
    }

    #[test]
    fn every_department_has_a_readout() {
        let mut world = World::new();
        let text = bevy::ecs::system::RunSystemOnce::run_system_once(
            &mut world,
            |data: DepartmentData| {
                let mut rng = rand::rng();
                Department::ALL
                    .iter()
                    .map(|department| data.readout(*department, false, &mut rng))
                    .collect::<Vec<_>>()
            },
        )
        .unwrap();
        for (department, text) in Department::ALL.iter().zip(&text) {
            assert!(
                text.starts_with(&label(*department).to_uppercase()),
                "{text}"
            );
            assert!(
                text.lines().count() >= 2,
                "{department:?} says nothing: {text}"
            );
        }
    }
}
