//! Local evidence of successful, authoritative actions, never requests.
use bevy::prelude::*;
use chem_sim::{ReagentId, Solution, Units};

#[derive(Message, Clone)]
pub(crate) enum ActionCommitted {
    PaperTest {
        actor: Entity,
        strip: Entity,
        sample: Entity,
        ph: f32,
    },
    Packaged {
        actor: Entity,
        machine: Entity,
        package: Entity,
        kind: crate::containers::ContainerKind,
        solution: Solution,
    },
    Transfer {
        actor: Entity,
        machine: Entity,
        sample: Entity,
        reagent: ReagentId,
        amount: Units,
        to_buffer: bool,
        source: Solution,
        buffer_was_empty: bool,
    },
    Purified {
        sample: Entity,
        machine: Entity,
        reagent: ReagentId,
    },
    Ground {
        actor: Entity,
        machine: Entity,
        sample: Entity,
        produce: crate::produce::ProduceId,
    },
    Applied {
        actor: Entity,
        item: Entity,
        target: Entity,
        solution: Solution,
    },
}

pub(crate) fn record(commands: &mut Commands, event: ActionCommitted) {
    commands.queue(move |world: &mut World| {
        if let Some(mut messages) = world.get_resource_mut::<Messages<ActionCommitted>>() {
            messages.write(event);
        }
    });
}
