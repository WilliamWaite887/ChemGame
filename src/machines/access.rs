use bevy::ecs::entity::MapEntities;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{from_behind, Machine};
use crate::body::{Bloodstream, Body};
use crate::interaction::{
    InteractionMode, MachinePanelAction, MachinePanelClosed, MachinePanelRequested,
};
use crate::lab::{AcousticOccluder, Solid};
use crate::player::Chemist;

#[derive(Debug, Serialize, Deserialize, MapEntities)]
struct PanelVisit {
    #[entities]
    actor: Entity,
    id: u64,
}

#[derive(Debug, Default, Serialize, Deserialize, MapEntities)]
pub(crate) struct MachineAccess {
    #[entities]
    visitors: Vec<PanelVisit>,
    #[entities]
    waiting: Vec<Entity>,
    turn: u64,
}

impl MachineAccess {
    pub(crate) fn visit(&self, actor: Entity) -> Option<u64> {
        self.visitors
            .iter()
            .find(|visit| visit.actor == actor)
            .map(|visit| visit.id)
    }

    pub(crate) fn queue_position(&self, actor: Entity) -> Option<usize> {
        self.waiting
            .iter()
            .position(|waiting| *waiting == actor)
            .map(|index| index + 1)
    }

    pub(crate) fn next(&self) -> Option<Entity> {
        self.waiting.first().copied()
    }

    pub(crate) fn viewer_count(&self, operator: Option<Entity>) -> usize {
        self.visitors
            .iter()
            .filter(|visit| Some(visit.actor) != operator)
            .count()
    }

    pub(crate) fn turn(&self) -> u64 {
        self.turn
    }
}

#[derive(Resource, Default)]
pub(crate) struct MachineVisitIds(u64);

impl Machine {
    pub(crate) fn can_handle_from_floor(&self, actor: Entity) -> bool {
        self.available_to(actor)
            && (self.access.visit(actor).is_none() || self.in_use_by == Some(actor))
    }

    pub(crate) fn operator_turn(&self, actor: Entity) -> Option<u64> {
        (self.disabled_for <= 0.0 && self.in_use_by == Some(actor)).then_some(self.access.turn)
    }

    fn grant_control(&mut self, actor: Entity) {
        self.access.turn += 1;
        self.in_use_by = Some(actor);
    }

    pub(super) fn open_visit(&mut self, actor: Entity, ids: &mut MachineVisitIds) -> u64 {
        ids.0 += 1;
        let id = ids.0;
        self.access.visitors.push(PanelVisit { actor, id });
        if self.disabled_for <= 0.0 && self.in_use_by.is_none() && self.access.next().is_none() {
            self.grant_control(actor);
        }
        id
    }

    fn remove_visit(&mut self, actor: Entity) {
        self.access.visitors.retain(|visit| visit.actor != actor);
        self.access.waiting.retain(|waiting| *waiting != actor);
        if self.in_use_by == Some(actor) {
            self.in_use_by = None;
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct MachineReach<'w, 's> {
    players: Query<'w, 's, &'static Transform, With<Chemist>>,
    barriers: Query<
        'w,
        's,
        (&'static Transform, &'static Solid),
        Or<(With<AcousticOccluder>, With<crate::door::Door>)>,
    >,
}

impl MachineReach<'_, '_> {
    pub(super) fn can_reach(&self, actor: Entity, machine: &Machine, at: &Transform) -> bool {
        let Ok(player) = self.players.get(actor) else {
            return false;
        };
        !from_behind(machine.kind, at, Some(player))
            && crate::interaction::authority_target_in_reach(
                player.translation,
                at.translation,
                crate::interaction::REACH,
            )
            && crate::interaction::clear_line(
                player.translation + Vec3::Y * 0.65,
                at.translation,
                &self.barriers,
            )
    }
}

/// Reconcile participants before handling any new walk-up or machine action.
/// The retained chemist body during reconnect grace has no `Chemist` component.
pub(super) fn maintain_access(
    mut machines: Query<(Entity, &mut Machine, Option<&Transform>)>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&Body>,
    blood: Query<&Bloodstream>,
    reach: MachineReach,
    mut modes: Query<&mut InteractionMode>,
    mut requests: MessageReader<FromClient<MachinePanelRequested>>,
    mut closed: MessageWriter<ToClients<MachinePanelClosed>>,
) {
    for mut mode in &mut modes {
        if mode
            .claimed_machine()
            .is_some_and(|machine| !machines.contains(machine))
        {
            *mode = InteractionMode::Roaming;
        }
    }
    for (entity, mut machine, at) in &mut machines {
        if machine.access.visitors.is_empty() {
            continue;
        }
        let leaving: Vec<_> = machine
            .access
            .visitors
            .iter()
            .filter(|visit| {
                !chemists.contains(visit.actor)
                    || super::incapacitated(visit.actor, &bodies, &blood)
                    || !at.is_some_and(|at| reach.can_reach(visit.actor, &machine, at))
            })
            .map(|visit| (visit.actor, visit.id))
            .collect();
        for (actor, visit) in leaving {
            machine.remove_visit(actor);
            close_mode(&mut modes, actor, entity);
            if let Ok((_, chemist)) = chemists.get(actor) {
                closed.write(ToClients {
                    targets: SendTargets::Single(chemist.client),
                    message: MachinePanelClosed { visit },
                });
            }
        }
    }

    for request in requests.read() {
        let Some(actor) = super::chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((entity, mut machine, _)) = machines.get_mut(request.machine) else {
            continue;
        };
        if machine.kind == super::MachineKind::SynthesisBench {
            if request.visit.is_none() && request.action == MachinePanelAction::Close {
                close_mode(&mut modes, actor, entity);
            }
            continue;
        }
        if request.visit.is_none() || machine.access.visit(actor) != request.visit {
            continue;
        }
        match request.action {
            MachinePanelAction::Request if machine.in_use_by != Some(actor) => {
                if machine.access.queue_position(actor).is_none() {
                    machine.access.waiting.push(actor);
                }
            }
            MachinePanelAction::Cancel => {
                machine.access.waiting.retain(|waiting| *waiting != actor)
            }
            MachinePanelAction::Release(turn) if machine.operator_turn(actor) == Some(turn) => {
                machine.in_use_by = None;
            }
            MachinePanelAction::Close => {
                machine.remove_visit(actor);
                close_mode(&mut modes, actor, entity);
            }
            _ => {}
        }
    }

    for (_, mut machine, _) in &mut machines {
        if machine.disabled_for <= 0.0 && machine.in_use_by.is_none() {
            if let Some(next) = machine.access.next() {
                machine.access.waiting.remove(0);
                machine.grant_control(next);
            }
        }
    }
}

fn close_mode(modes: &mut Query<&mut InteractionMode>, actor: Entity, machine: Entity) {
    if let Ok(mut mode) = modes.get_mut(actor) {
        if mode.claimed_machine() == Some(machine) {
            *mode = InteractionMode::Roaming;
        }
    }
}
