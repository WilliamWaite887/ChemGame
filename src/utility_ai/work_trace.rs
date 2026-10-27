//! Authority-only, action-instance-correlated evidence of physical work.
use super::*;

#[derive(Message, Clone, Debug)]
pub(super) struct WorkProgress {
    pub agent: Entity,
    pub instance: u64,
    pub kind: String,
    pub phase: &'static str,
    pub destination: Vec3,
}

pub(super) fn progress(
    commands: &mut Commands,
    agent: Entity,
    action: &CurrentAction,
    board: Option<&JobBoard>,
    phase: &'static str,
    destination: Vec3,
) {
    if action.key.action != UtilityActionId::PerformJob {
        return;
    }
    let kind = board
        .and_then(|b| b.ticket(JobTicketId(action.key.target_key)))
        .map_or_else(|| "withdrawn job".into(), |t| t.kind.clone());
    let event = WorkProgress {
        agent,
        instance: action.instance,
        kind,
        phase,
        destination,
    };
    commands.queue(move |world: &mut World| {
        if let Some(mut events) = world.get_resource_mut::<Messages<WorkProgress>>() {
            events.write(event);
        }
    });
}

/// Called by adapters only after their consequence has actually committed.
/// Queued just like stagecraft cues so small domain tests need no log resources.
pub(super) fn applied(commands: &mut Commands, result: &UtilityActionResolved) {
    acknowledge(commands, result.consequence(ConsequenceResult::Applied));
}

/// Called by adapters when a completed action's consequence could not commit,
/// so the log says why instead of leaving a bare `Completed`.
pub(super) fn prevented(
    commands: &mut Commands,
    result: &UtilityActionResolved,
    reason: ConsequenceFailure,
) {
    acknowledge(
        commands,
        result.consequence(ConsequenceResult::Prevented(reason)),
    );
}

fn acknowledge(commands: &mut Commands, outcome: UtilityConsequenceResolved) {
    commands.queue(move |world: &mut World| {
        let Some(mut ledger) = world.get_resource_mut::<UtilityConsequenceLedger>() else {
            return;
        };
        if ledger.record(outcome) {
            if let Some(mut events) =
                world.get_resource_mut::<Messages<UtilityConsequenceResolved>>()
            {
                events.write(outcome);
            }
        }
    });
}
