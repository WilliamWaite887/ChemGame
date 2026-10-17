//! The deliberate supply handoff and the focused medicine comparison share
//! the normal manual, scoring and chemical simulation.
use super::*;

/// Only visible container information belongs here. A plausible label does
/// not certify the chemistry, and this readout must not identify its contents.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct DonationHand {
    hand: Hand,
    name: Option<String>,
    vessel: Option<String>,
    amount: Units,
    labelled: bool,
    reacting: bool,
}

impl DonationHand {
    pub(super) fn read(view: &StorageView, containers: &SlotContents) -> Self {
        let Some(player) = view.local.iter().next() else {
            return Self::default();
        };
        let hand = view.active_hand.get(player).copied().unwrap_or_default().0;
        let mut held = Self { hand, ..default() };
        let Some((item, _)) = view
            .carried
            .iter()
            .find(|(_, slot)| slot.owner == player && slot.slot == CarrySlot::Hand(hand))
        else {
            return held;
        };
        let marked = view
            .written
            .get(item)
            .ok()
            .filter(|label| !label.0.trim().is_empty());
        held.labelled = marked.is_some();
        held.name = Some(describe_item(item, view, containers).name);
        if let Ok((container, _)) = containers.get(item) {
            held.vessel = Some(container.kind.label().to_string());
            held.amount = container.solution.total_volume();
            held.reacting = chem_sim::is_reacting(&container.solution, &view.db.reactions);
        }
        held
    }

    fn unavailable(&self) -> Option<&'static str> {
        if self.name.is_none() {
            Some("Hold labelled medicine to donate.")
        } else if self.vessel.is_none() {
            Some("Hold a medicine container to donate.")
        } else if !self.amount.is_positive() {
            Some("This container is empty.")
        } else if !self.labelled {
            Some("Label the medicine before donating.")
        } else if self.reacting {
            Some("Wait for the batch to finish reacting.")
        } else {
            None
        }
    }
}

fn stock_columns() -> Node {
    Node {
        width: percent(100),
        display: Display::Grid,
        grid_template_columns: vec![
            GridTrack::fr(1.0),
            GridTrack::fr(0.65),
            GridTrack::fr(1.35),
            GridTrack::fr(0.8),
        ],
        align_items: AlignItems::Center,
        column_gap: px(12),
        ..default()
    }
}

pub(super) fn intake_body(
    panel: &mut ChildSpawnerCommands,
    status: &StationStatusSnapshot,
    held: &DonationHand,
) {
    use crate::utility_ai::{AidState, StockLevel};
    let accent = machine_accent(MachineKind::MedicalSupplyIntake);
    let warning = Color::srgb(0.96, 0.77, 0.42);
    let unavailable = held.unavailable();
    panel
        .spawn((
            Node {
                width: percent(100),
                padding: UiRect::all(px(12)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(16),
                row_gap: px(10),
                border_radius: BorderRadius::all(px(6)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|handoff| {
            handoff
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    flex_basis: px(260),
                    min_width: px(0),
                    row_gap: px(5),
                    ..default()
                })
                .with_children(|item| {
                    item.spawn(Node {
                        flex_wrap: FlexWrap::Wrap, column_gap: px(16), row_gap: px(4),
                        align_items: AlignItems::Center, ..default()
                    }).with_children(|meta| {
                        meta.spawn(label(format!("DONATE / ACTIVE {}", held.hand.label().to_uppercase()), 12.0, accent));
                        if let Some(vessel) = &held.vessel {
                            meta.spawn(label(format!("{vessel} / {}", held.amount), 13.0, TEXT_SECONDARY));
                        }
                    });
                    item.spawn(label(
                        held.name.as_deref().unwrap_or("Nothing held"),
                        17.0,
                        TEXT,
                    ));
                    if let Some(reason) = unavailable {
                        item.spawn(label(reason, 12.0, TEXT_SECONDARY));
                    }
                });
            handoff.spawn(styled_button(
                "Donate held medicine",
                PanelAction::DonateMedicalMedicine,
                if unavailable.is_some() {
                    ButtonTone::Disabled
                } else {
                    ButtonTone::Primary
                },
            )).insert(TooltipSource::new("Donate held medicine", "Staff assess labelled medicine before shelving. Incoming medicine becomes available after assessment."));
        });

    let aid = status
        .get(Department::Medical)
        .and_then(|department| department.aid.as_ref());
    if let Some(aid) = aid {
        if let Some(notice) = &aid.notice {
            panel
                .spawn((
                    section(),
                    BackgroundColor(INSET_BG),
                    BorderColor::all(warning),
                ))
                .insert(Node {
                    border: UiRect::left(px(3)),
                    ..section()
                })
                .with_children(|notice_box| {
                    notice_box.spawn(label(notice, 13.0, warning));
                });
        }
        if let Some(state) = aid.state {
            let (title, detail, color) = match state {
                AidState::AwaitingAssessment => (
                    "Received / Awaiting assessment",
                    "Staff will assess this batch before shelving it.",
                    warning,
                ),
                AidState::Accepted => (
                    "Accepted / Shelving",
                    "Staff are moving this batch into treatment stock.",
                    accent,
                ),
                AidState::Stored => ("Stored", "Available for treatment.", GOOD_TEXT),
                AidState::ReservedForUse => (
                    "In use",
                    "Medical has reserved medicine for treatment.",
                    accent,
                ),
                AidState::Used => (
                    "Used",
                    "This batch has been used for treatment.",
                    TEXT_SECONDARY,
                ),
                AidState::Returned => ("Returned", "Medical has returned this batch.", warning),
                AidState::Rejected => ("Rejected", "Medical has set this batch aside.", ERROR_TEXT),
                AidState::Quarantined => (
                    "Quarantined",
                    "Medical has set this batch aside.",
                    ERROR_TEXT,
                ),
                AidState::Disposed => (
                    "Disposed",
                    "Medical has disposed of this batch.",
                    TEXT_SECONDARY,
                ),
            };
            panel
                .spawn((
                    Node {
                        width: percent(100),
                        padding: UiRect::axes(px(12), px(8)),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4),
                        flex_shrink: 0.0,
                        border: UiRect::left(px(3)),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(INSET_BG),
                    BorderColor::all(color),
                ))
                .with_children(|receipt| {
                    receipt.spawn(label(
                        format!(
                            "{title}: {}",
                            aid.claimed_label.as_deref().unwrap_or("unlabelled")
                        ),
                        14.0,
                        color,
                    ));
                    if aid.notice.is_none() || state != AidState::AwaitingAssessment {
                        receipt.spawn(label(detail, 12.0, TEXT_SECONDARY));
                    }
                });
        }
    }

    panel
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            flex_wrap: FlexWrap::Wrap,
            row_gap: px(4),
            column_gap: px(12),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                "MEDICINE SHELF",
                13.0,
                section_title_color(MachineKind::MedicalSupplyIntake),
            ));
            header.spawn(label("1 complete dose = 5u", 12.0, TEXT_SECONDARY));
        });
    panel
        .spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            row_gap: px(3),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|shelf| {
            shelf
                .spawn(Node {
                    padding: UiRect::horizontal(px(10)),
                    ..stock_columns()
                })
                .with_children(|head| {
                    for title in ["CLASS", "DOSES", "ON SHELF", "INCOMING"] {
                        head.spawn(label(title, 12.0, TEXT_SECONDARY));
                    }
                });
            let Some(aid) = aid.filter(|aid| !aid.stock.is_empty()) else {
                shelf.spawn(label(
                    "Waiting for Medical's stock report...",
                    14.0,
                    TEXT_SECONDARY,
                ));
                return;
            };
            for reading in &aid.stock {
                let color = match reading.level {
                    StockLevel::Out => ERROR_TEXT,
                    StockLevel::Low => warning,
                    StockLevel::Stocked => accent,
                };
                shelf
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(10), px(5)),
                            border_radius: BorderRadius::all(px(4)),
                            ..stock_columns()
                        },
                        BackgroundColor(INSET_BG),
                    ))
                    .with_children(|row| {
                        row.spawn(label(
                            format!(
                                "{}{}",
                                reading.injury,
                                if reading.shared { " *" } else { "" }
                            ),
                            14.0,
                            if reading.level == StockLevel::Stocked {
                                TEXT
                            } else {
                                color
                            },
                        ));
                        let doses = match reading.level {
                            StockLevel::Out if reading.remaining.is_positive() => {
                                "0 / partial".to_string()
                            }
                            StockLevel::Out => "0 / out".to_string(),
                            StockLevel::Low => format!("{} / low", reading.doses),
                            StockLevel::Stocked => reading.doses.to_string(),
                        };
                        row.spawn(label(doses, 14.0, color));
                        let volume = if reading.partial.is_positive() {
                            format!("{} / {} partial", reading.remaining, reading.partial)
                        } else {
                            reading.remaining.to_string()
                        };
                        row.spawn(label(volume, 13.0, TEXT_SECONDARY));
                        row.spawn(label(
                            if reading.incoming.is_positive() {
                                format!("+{}", reading.incoming)
                            } else {
                                "--".into()
                            },
                            14.0,
                            if reading.incoming.is_positive() {
                                accent
                            } else {
                                TEXT_DIM
                            },
                        ));
                    });
            }
            if aid.stock.iter().any(|reading| reading.shared) {
                shelf.spawn(label(
                    "* Shared medicine. Class quantities overlap.",
                    12.0,
                    TEXT_SECONDARY,
                ));
            }
        });
}

pub(super) struct MedicineChoice {
    pub reaction: ReactionId,
    pub name: String,
    pub state: RecipeState,
    pub medal: Medal,
    pub standing: i32,
    pub credits: u32,
    pub research: u32,
    pub rating: crate::utility_ai::medical_stock::TreatmentRating,
}

pub(super) fn choices(
    db: &ChemDb,
    knowledge: &Knowledge,
    focused: &BookOrder,
) -> Vec<MedicineChoice> {
    let crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(need)) = focused.wanted else {
        return Vec::new();
    };
    let progress = RecipeProgress::new(db, knowledge);
    let steps = db.synthesis_steps();
    let mut seen = std::collections::HashSet::new();
    let mut choices: Vec<_> = db
        .reactions
        .iter()
        .filter(|reaction| !reaction.residue)
        .filter_map(|reaction| {
            let product = reaction.products.first()?.0;
            let medal = focused.tier_for(db, product)?;
            if !seen.insert(product) {
                return None;
            }
            let reagent = db.reagents.get(product);
            Some(MedicineChoice {
                reaction: reaction.id,
                name: reagent.name.clone(),
                state: progress.state(knowledge, reaction),
                medal,
                standing: focused.success_base + reagent.potency.saturating_sub(1) as i32,
                credits: crate::orders::delivery_pay(
                    steps.get(&product).copied().unwrap_or(0),
                    reagent.potency,
                    1.0,
                ),
                research: crate::knowledge::research_for_delivery_at_purity(reagent.potency, 1.0),
                rating: crate::utility_ai::medical_stock::treatment_rating(db, product, need),
            })
        })
        .collect();
    choices.sort_by(|a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| {
                b.rating
                    .relief_seconds
                    .unwrap_or(b.rating.healing)
                    .total_cmp(&a.rating.relief_seconds.unwrap_or(a.rating.healing))
            })
            .then_with(|| b.standing.cmp(&a.standing))
            .then_with(|| a.name.cmp(&b.name))
    });
    choices
}

pub(super) fn comparison(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    focused: &BookOrder,
) {
    let crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(need)) = focused.wanted else {
        return;
    };
    columns.spawn(Node {
        width: percent(100), min_height: px(0), height: percent(100),
        flex_direction: FlexDirection::Column, row_gap: px(10), overflow: Overflow::clip(), ..default()
    }).with_children(|pane| {
        pane.spawn(label(format!("{} MEDICINE / CHOOSE YOUR SUPPLY", crate::utility_ai::medical_stock::class_name(need).to_uppercase()), 19.0, TEXT));
        pane.spawn(label("Pure 5u reference dose, normal treatment route, 60 seconds. Rewards assume a clean, complete delivery now.", 12.0, TEXT_SECONDARY));
        pane.spawn((Node {
            width: percent(100), flex_grow: 1.0, flex_basis: px(0), min_height: px(0),
            flex_direction: FlexDirection::Column, row_gap: px(8),
            overflow: Overflow::scroll_y(), ..default()
        }, ScrollPosition::default())).with_children(|list| {
            for choice in choices(db, knowledge, focused) {
                list.spawn(Node {
                    width: percent(100), padding: UiRect::all(px(12)),
                    flex_direction: FlexDirection::Column, row_gap: px(7),
                    border: UiRect::all(px(1)), flex_shrink: 0.0, ..default()
                }).insert((BackgroundColor(SECTION_BG), BorderColor::all(choice.medal.color().with_alpha(0.45))))
                    .with_children(|card| {
                        card.spawn(Node { flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center, column_gap: px(12), row_gap: px(6), ..default() }).with_children(|header| {
                            header.spawn(styled_button(&choice.name, PanelAction::OpenRecipe(choice.reaction), ButtonTone::Primary));
                            header.spawn(label(choice.state.label(), 12.0, choice.state.color()));
                            header.spawn(label(choice.medal.label(), 14.0, choice.medal.color()));
                        });
                        let healing = choice.rating.relief_seconds.map_or_else(
                            || format!("Healing: {:.1} per 5u / {:.2} per second", choice.rating.healing, choice.rating.per_second),
                            |seconds| format!("Relief: {:.0}s sooner per 5u", seconds));
                        card.spawn(Node { flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center, column_gap: px(24), row_gap: px(6), ..default() }).with_children(|scores| {
                            scores.spawn(label(healing, 14.0, GOOD_TEXT));
                            scores.spawn(label(format!("{:+} standing   {} cr   {} research", choice.standing, choice.credits, choice.research), 13.0, TEXT));
                        });
                        if !choice.rating.side_effects.is_empty() {
                            card.spawn(label(format!("Side effects: {}", choice.rating.side_effects.join(", ")), 12.0, ERROR_TEXT));
                        }
                    });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn donation_readout_follows_the_active_hand_and_keeps_labels_authoritative() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "medical-intake");
        let player = app
            .world_mut()
            .query_filtered::<Entity, With<LocalPlayer>>()
            .single(app.world())
            .unwrap();
        let right = app
            .world_mut()
            .query::<(Entity, &InventorySlot)>()
            .iter(app.world())
            .find(|(_, slot)| slot.owner == player)
            .unwrap()
            .0;
        let water = app.world().resource::<ChemDb>().reagent("water");
        let mut disguised = Container::new(ContainerKind::Bottle);
        assert_eq!(disguised.solution.add(water, Units::whole(30)), Units::ZERO);
        app.world_mut().entity_mut(right).insert(disguised);
        app.update();
        let text = |app: &mut App| -> Vec<String> {
            app.world_mut()
                .query::<&Text>()
                .iter(app.world())
                .map(|text| text.0.clone())
                .collect()
        };
        let shown = text(&mut app);
        assert!(
            shown
                .iter()
                .any(|line| line.contains("Kelotane / burn medicine for Medical"))
        );
        assert!(shown.iter().any(|line| line == "Bottle / 30u"));
        assert!(!shown.iter().any(|line| line.contains("Water")));

        let mut left = Container::new(ContainerKind::Bottle);
        assert_eq!(left.solution.add(water, Units::whole(5)), Units::ZERO);
        app.world_mut().spawn((
            left,
            crate::labels::Label("Mannitol".into()),
            InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Left),
            },
        ));
        app.world_mut()
            .entity_mut(player)
            .insert(crate::containers::ActiveHand(Hand::Left));
        app.update();
        let shown = text(&mut app);
        assert!(shown.iter().any(|line| line == "DONATE / ACTIVE LEFT HAND"));
        assert!(shown.iter().any(|line| line == "\"Mannitol\""));
        assert!(shown.iter().any(|line| line == "Bottle / 5u"));
        assert!(
            !shown
                .iter()
                .any(|line| line.contains("Kelotane / burn medicine"))
        );

        // Both hands still hold their original items; only the selected hand
        // changes. A missing signature field would leave the old readout here.
        app.world_mut()
            .entity_mut(player)
            .insert(crate::containers::ActiveHand(Hand::Right));
        app.update();
        assert!(text(&mut app).iter().any(|line| line == "Bottle / 30u"));
        app.world_mut().entity_mut(right).remove::<InventorySlot>();
        app.update();
        assert!(text(&mut app).iter().any(|line| line == "Nothing held"));
        let disabled = app
            .world_mut()
            .query::<(&PanelAction, &ButtonTone)>()
            .iter(app.world())
            .any(|(action, tone)| {
                matches!(action, PanelAction::DonateMedicalMedicine)
                    && *tone == ButtonTone::Disabled
            });
        assert!(
            disabled,
            "an empty active hand must not offer another donation"
        );
    }

    #[test]
    fn medical_renders_exactly_five_class_readings_even_with_a_legacy_operating_percentage() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        let db = app.world().resource::<ChemDb>();
        let mut intakes = crate::utility_ai::AidIntakes::default();
        crate::utility_ai::medical_stock::seed_starter_stock(&mut intakes, db);
        let readings = crate::utility_ai::medical_stock::CLASSES
            .iter()
            .map(|(_, _, name, _)| crate::utility_ai::StockReading {
                injury: (*name).to_string(),
                doses: 2,
                level: crate::utility_ai::StockLevel::Stocked,
                remaining: Units::whole(10),
                partial: Units::ZERO,
                incoming: Units::ZERO,
                shared: false,
            })
            .collect();
        app.world_mut().spawn((
            crate::utility_ai::public::DepartmentStatusRow(Department::Medical),
            crate::utility_ai::PublicDepartmentStatus {
                supply_percent: Some(77),
                ..crate::utility_ai::PublicDepartmentStatus::empty(Department::Medical)
            },
            crate::utility_ai::PublicAidStatus {
                department: Department::Medical,
                state: None,
                claimed_label: None,
                stock: readings,
                notice: None,
            },
        ));
        super::super::design_preview::open_directory(&mut app, Department::Medical, None);
        app.update();
        let mut query = app.world_mut().query::<&Text>();
        let labels: Vec<_> = query
            .iter(app.world())
            .map(|text| text.0.as_str())
            .collect();
        for (_, _, class, _) in crate::utility_ai::medical_stock::CLASSES {
            assert_eq!(
                labels.iter().filter(|text| **text == class).count(),
                1,
                "{class} class card"
            );
        }
        assert!(!labels.contains(&"Operating supplies"));
        assert!(!labels.contains(&"77%"));
        assert_eq!(
            labels
                .iter()
                .filter(|text| **text == "complete doses")
                .count(),
            5
        );
    }

    #[test]
    fn focused_burn_stock_compares_actual_treatments_without_locking_a_reagent() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        let db = app.world().resource::<ChemDb>();
        let knowledge = app.world().resource::<Knowledge>();
        let focused = BookOrder {
            entity: Entity::PLACEHOLDER,
            label: "More burn medicine".into(),
            wanted: crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(
                crate::orders::Need::Burns,
            )),
            success_base: 2,
        };
        let choices = choices(db, knowledge, &focused);
        let kelotane = choices
            .iter()
            .find(|choice| choice.name == "Kelotane")
            .unwrap();
        let dermaline = choices
            .iter()
            .find(|choice| choice.name == "Dermaline")
            .unwrap();
        assert!(dermaline.rating.healing > kelotane.rating.healing);
        assert!(dermaline.standing > kelotane.standing);
        assert!(choices.iter().any(|choice| choice.name == "Tricordrazine"));
        assert!(!choices.iter().any(|choice| choice.name == "Inaprovaline"));
        assert!(!choices.iter().any(|choice| choice.name == "Mannitol"));
        assert!(matches!(
            focused.wanted,
            crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(crate::orders::Need::Burns))
        ));
    }
}
