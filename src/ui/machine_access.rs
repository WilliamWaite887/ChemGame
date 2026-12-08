use super::*;
use crate::interaction::MachinePanelAction;
use crate::player::{display_name, PlayerAccount};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PanelStatus {
    actor: Entity,
    operator: Option<Entity>,
    operator_name: Option<String>,
    position: Option<usize>,
    next: Option<Entity>,
    viewers: usize,
    visit: Option<u64>,
    turn: Option<u64>,
    offline: bool,
}

impl PanelStatus {
    pub(super) fn read(machine: &Machine, actor: Entity, names: &Query<&PlayerAccount>) -> Self {
        Self {
            actor,
            operator: machine.in_use_by,
            operator_name: machine
                .in_use_by
                .and_then(|operator| names.get(operator).ok())
                .map(|account| display_name(account.0)),
            position: machine.access.queue_position(actor),
            next: machine.access.next(),
            viewers: machine.access.viewer_count(machine.in_use_by),
            visit: machine.access.visit(actor),
            turn: machine.operator_turn(actor),
            offline: machine.disabled_for > 0.0,
        }
    }

    pub(super) fn draw(&self, panel: &mut ChildSpawnerCommands) {
        if self.visit.is_none() {
            return;
        }
        let (status, caption, action) = if self.operator == Some(self.actor) && !self.offline {
            let status = match self.viewers {
                0 => "Operating".to_string(),
                count => format!("Operating · {count} watching"),
            };
            let caption = if self.next.is_some() {
                "Pass control"
            } else {
                "Release control"
            };
            (status, caption, self.turn.map(MachinePanelAction::Release))
        } else {
            let status = if self.offline {
                "Watching · controls offline".to_string()
            } else if self.operator.is_some() {
                format!(
                    "Watching {}",
                    self.operator_name.as_deref().unwrap_or("another chemist")
                )
            } else {
                "Watching · controls available".to_string()
            };
            if let Some(position) = self.position {
                (
                    format!("{status} · #{position} in line"),
                    "Cancel request",
                    Some(MachinePanelAction::Cancel),
                )
            } else {
                (status, "Request control", Some(MachinePanelAction::Request))
            }
        };
        panel.spawn(wrap_row()).with_children(|row| {
            row.spawn(label(status, 13.0, TEXT_SECONDARY));
            if let Some(action) = action {
                row.spawn(styled_button(
                    caption,
                    PanelAction::MachineAccess(action),
                    ButtonTone::Utility,
                ));
            }
        });
    }
}

#[derive(SystemParam)]
pub(super) struct TransferItems<'w, 's> {
    inventory: Query<'w, 's, (Entity, &'static InventorySlot)>,
    containers: Query<'w, 's, &'static Container>,
}

impl TransferItems<'_, '_> {
    pub(super) fn carried(&self, actor: Entity, from: CarrySlot) -> Option<Entity> {
        self.inventory
            .iter()
            .find_map(|(item, cell)| (cell.owner == actor && cell.slot == from).then_some(item))
    }

    fn portable(&self, item: Entity) -> bool {
        self.containers
            .get(item)
            .is_ok_and(crate::machines::portable_container)
    }
}

pub(super) fn allows_action(
    action: &PanelAction,
    actor: Entity,
    machine: &Machine,
    items: &TransferItems,
    selected: Option<CarrySlot>,
) -> bool {
    if machine.operator_turn(actor).is_some() {
        return true;
    }
    let transfers = machine.disabled_for <= 0.0 && machine.access.visit(actor).is_some();
    match action {
        PanelAction::Eject(_) => transfers,
        PanelAction::Take(item) => transfers && items.portable(*item),
        PanelAction::LoadSlot(_) => {
            transfers
                && selected
                    .and_then(|from| items.carried(actor, from))
                    .is_some_and(|item| items.portable(item))
        }
        PanelAction::SetAmount(_)
        | PanelAction::Dispense(_)
        | PanelAction::AdjustPh(..)
        | PanelAction::UnlockAll
        | PanelAction::Empty(_)
        | PanelAction::Package(_)
        | PanelAction::Restock(_)
        | PanelAction::FocusRestockCount
        | PanelAction::FinishPackage
        | PanelAction::UseNextBeaker(..)
        | PanelAction::PackageAmount(_)
        | PanelAction::PackagerPour(_)
        | PanelAction::Tank(..)
        | PanelAction::Donate(..)
        | PanelAction::CancelDonation(..)
        | PanelAction::HearRequest(..)
        | PanelAction::FocusPackageLabel
        | PanelAction::FocusAmount
        | PanelAction::PrintReport(_)
        | PanelAction::Analyze
        | PanelAction::Purify(..)
        | PanelAction::Grind(_)
        | PanelAction::TogglePower
        | PanelAction::UpgradeDispenser
        | PanelAction::ToggleAcceptingOrders
        | PanelAction::CallItAShift
        | PanelAction::OpenUpAgain
        | PanelAction::Requisition(_)
        | PanelAction::NpcPack(_)
        | PanelAction::Underworld(_) => false,
        _ => true,
    }
}

pub(super) fn disable_buttons(
    local: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    mut buttons: Query<(
        Option<&PanelAction>,
        Has<super::reaction_chamber::TempSlider>,
        &mut ButtonTone,
    )>,
    items: TransferItems,
    book: Res<BookView>,
    output: Query<&InSlotC>,
) {
    let Some((actor, InteractionMode::UsingMachine(machine))) = local.iter().next() else {
        return;
    };
    let station = *machine;
    let Ok(machine) = machines.get(station) else {
        return;
    };
    if !machine.kind.has_shared_panel() {
        return;
    }
    let output_full =
        machine.kind == MachineKind::Packager && output.iter().any(|slot| slot.0 == station);
    for (action, thermostat, mut tone) in &mut buttons {
        let disabled = action.is_some_and(|action| {
            !allows_action(action, actor, machine, &items, book.held_slot)
                || (output_full && matches!(action, PanelAction::FinishPackage))
        }) || (thermostat && machine.operator_turn(actor).is_none());
        if disabled && *tone != ButtonTone::Disabled {
            *tone = ButtonTone::Disabled;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::InteractRequested;
    use crate::player::Chemist;
    use bevy_replicon::prelude::{ClientId, FromClient};

    #[test]
    fn a_viewer_can_focus_container_actions_and_request_control() {
        let mut app = crate::machines::tests::test_app();
        app.init_resource::<BookView>()
            .add_systems(Update, disable_buttons);
        let machine = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::ReactionChamber),
                Transform::default(),
            ))
            .id();
        let operator = ClientId::Client(app.world_mut().spawn_empty().id());
        let viewer = ClientId::Client(app.world_mut().spawn_empty().id());
        app.world_mut().spawn((
            Chemist { client: operator },
            Transform::default(),
            InteractionMode::Roaming,
        ));
        let viewer_actor = app
            .world_mut()
            .spawn((
                Chemist { client: viewer },
                Transform::default(),
                InteractionMode::Roaming,
            ))
            .id();
        for client_id in [operator, viewer] {
            app.world_mut().write_message(FromClient {
                client_id,
                message: InteractRequested { target: machine },
            });
        }
        app.update();
        app.world_mut().entity_mut(viewer_actor).insert(LocalPlayer);
        let eject = app
            .world_mut()
            .spawn((PanelAction::Eject(MachineSlot::A), ButtonTone::Choice))
            .id();
        let request = app
            .world_mut()
            .spawn((
                PanelAction::MachineAccess(MachinePanelAction::Request),
                ButtonTone::Choice,
            ))
            .id();
        let heat = app
            .world_mut()
            .spawn((PanelAction::TogglePower, ButtonTone::Choice))
            .id();
        let slider = app
            .world_mut()
            .spawn((
                super::super::reaction_chamber::TempSlider,
                ButtonTone::Choice,
            ))
            .id();
        app.update();
        for button in [eject, request] {
            assert_eq!(
                app.world().get::<ButtonTone>(button),
                Some(&ButtonTone::Choice)
            );
        }
        for button in [heat, slider] {
            assert_eq!(
                app.world().get::<ButtonTone>(button),
                Some(&ButtonTone::Disabled)
            );
        }
    }
}
