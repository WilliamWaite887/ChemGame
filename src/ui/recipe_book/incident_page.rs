use super::*;
use crate::arc::incidents::{Incident, IncidentNotice, Step, Supply};
use crate::arc::{AntagId, ArcOutcome, CampaignId};

pub(in crate::ui) const ACCENT: Color = Color::srgb(0.98, 0.68, 0.40);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    id: CampaignId,
    antag: AntagId,
    incident: Incident,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) struct Shelf {
    has_guides: bool,
    active: Vec<Entry>,
    selected: Option<CampaignId>,
    result: Option<(CampaignId, ArcOutcome)>,
}

impl Shelf {
    pub(in crate::ui) fn new(roster: Option<&Campaign>, view: &BookView) -> Self {
        let Some(roster) = roster else {
            return Self::default();
        };
        let has_guides = roster
            .arcs()
            .any(|arc| roster.incident_guide(arc).is_some());
        if view.tab != BookTab::Incidents {
            return Self {
                has_guides,
                ..default()
            };
        }
        let mut active: Vec<_> = roster
            .arcs()
            .filter_map(|arc| {
                Some(Entry {
                    id: arc.id,
                    antag: arc.antag,
                    incident: roster.incident_guide(arc)?.clone(),
                })
            })
            .collect();
        active.sort_by_key(|entry| entry.id.0);
        let result = view
            .incident
            .and_then(|id| outcome(roster, id).map(|outcome| (id, outcome)));
        Self {
            has_guides,
            active,
            selected: view.incident,
            result,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.has_guides || self.result.is_some()
    }
}

fn outcome(roster: &Campaign, id: CampaignId) -> Option<ArcOutcome> {
    if let Some(arc) = roster.active_by_id(id) {
        return (roster.first_incident(arc.antag) == Some(id))
            .then_some(arc.outcome)
            .flatten();
    }
    roster
        .completed
        .iter()
        .find(|arc| arc.id == id && roster.first_incident(arc.antag) == Some(id))
        .map(|arc| arc.outcome)
}

pub(in crate::ui) fn update_selection(
    roster: Option<Res<Campaign>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut book: ResMut<BookView>,
) {
    if book.tab != BookTab::Incidents {
        return;
    }
    let reading = modes
        .iter()
        .any(|mode| matches!(mode, InteractionMode::ReadingBook(_)));
    let roster = roster.as_deref();
    if let Some((roster, id)) = roster.zip(book.incident) {
        let active = roster
            .active_by_id(id)
            .and_then(|arc| roster.incident_guide(arc))
            .is_some();
        if active || reading && !book.returning_to_incident && outcome(roster, id).is_some() {
            if book.returning_to_incident {
                book.returning_to_incident = false;
            }
            return;
        }
    }
    book.incident = roster.and_then(|roster| {
        roster
            .arcs()
            .filter(|arc| roster.incident_guide(arc).is_some())
            .map(|arc| arc.id)
            .min_by_key(|id| id.0)
    });
    book.returning_to_incident = false;
    book.manual_focus = None;
    if book.incident.is_none() {
        book.tab = BookTab::Recipes;
    }
}

pub(in crate::ui) fn announce(
    mut notices: MessageReader<IncidentNotice>,
    mut toasts: MessageWriter<ShowToast>,
) {
    if notices.read().count() > 0 {
        toasts.write(ShowToast {
            kicker: "FIELD MANUAL",
            title: "Incident guide available".into(),
            subtitle: "Open the Incidents tab or check the standing board.".into(),
            background: Color::srgba(0.24, 0.14, 0.08, 0.96),
        });
    }
}

pub(super) fn body(parent: &mut ChildSpawnerCommands, manual: &Manual, shelf: &Shelf) {
    parent
        .spawn(
            manual
                .scrolls
                .pane(ManualPane::Incident(shelf.selected), manual_scroller()),
        )
        .with_children(|pane| {
            if shelf.active.len() + usize::from(shelf.result.is_some()) > 1 {
                pane.spawn(manual_row()).with_children(|tabs| {
                    for entry in &shelf.active {
                        manual_button(
                            tabs,
                            manual.fonts,
                            title(entry),
                            PanelAction::OpenIncident(entry.id),
                            ButtonTone::Utility,
                            Some(entry.id) == shelf.selected,
                        );
                    }
                });
            }
            if let Some((_, outcome)) = shelf.result {
                let (heading, detail) = result_text(outcome);
                pane.spawn(reference::words(manual.fonts, heading, 24.0, TEXT, true));
                pane.spawn(reference::words(
                    manual.fonts,
                    detail,
                    16.0,
                    TEXT_SECONDARY,
                    false,
                ));
                pane.spawn(manual_row()).with_children(|row| {
                    manual_button(
                        row,
                        manual.fonts,
                        "Back to recipes",
                        PanelAction::ShowBookTab(BookTab::Recipes),
                        ButtonTone::Utility,
                        false,
                    );
                });
            } else if let Some(entry) = shelf
                .active
                .iter()
                .find(|entry| Some(entry.id) == shelf.selected)
                .or_else(|| shelf.active.first())
            {
                article(pane, manual, entry);
            }
        });
}

fn title(entry: &Entry) -> &'static str {
    match (entry.antag, entry.incident.confirmed) {
        (AntagId::Cult, true) => "Cult activity",
        (AntagId::Cult, false) => "Ritual markings",
        (AntagId::Spy, _) => "Assay locker tampering",
        (AntagId::Blob, _) => "Spreading growth",
        (AntagId::Ai, _) => "JOYEUSE override",
        (AntagId::Changeling, true) => "Organism containment",
        (AntagId::Changeling, false) => "Missing crew member",
    }
}

fn article(pane: &mut ChildSpawnerCommands, manual: &Manual, entry: &Entry) {
    let incident = &entry.incident;
    pane.spawn(manual_row()).with_children(|header| {
        header.spawn(manual_emblem(
            manual.icons,
            BookIcon::Critical,
            ACCENT,
            36.0,
        ));
        header.spawn(reference::words(
            manual.fonts,
            title(entry),
            24.0,
            TEXT,
            true,
        ));
    });
    pane.spawn(reference::words(
        manual.fonts,
        &incident.clue,
        16.0,
        TEXT_SECONDARY,
        false,
    ));

    let (action, detail) = instruction(incident.step);
    pane.spawn((
        Node {
            padding: UiRect::all(px(14)),
            border: UiRect::left(px(3)),
            border_radius: BorderRadius::all(px(5)),
            width: px(680),
            max_width: percent(100),
            flex_shrink: 0.0,
            ..manual_column()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(ACCENT),
    ))
    .with_children(|next| {
        next.spawn(reference::words(manual.fonts, action, 21.0, TEXT, true));
        next.spawn(reference::words(
            manual.fonts,
            &incident.place,
            15.0,
            ACCENT,
            true,
        ));
        next.spawn(reference::words(manual.fonts, detail, 16.0, TEXT, false));
        if let Some(progress) = &incident.progress {
            next.spawn(reference::words(
                manual.fonts,
                progress,
                15.0,
                TEXT_SECONDARY,
                false,
            ));
        }
    });
    if !incident.supplies.is_empty() {
        pane.spawn(Node {
            width: px(680),
            max_width: percent(100),
            padding: UiRect::axes(px(14), px(2)),
            flex_shrink: 0.0,
            ..manual_column()
        })
        .with_children(|supplies| {
            for supply in &incident.supplies {
                supply_row(supplies, manual, entry.id, supply);
            }
        });
    }
}

fn supply_row(pane: &mut ChildSpawnerCommands, manual: &Manual, id: CampaignId, supply: &Supply) {
    let reagent = manual.db.reagents.id_of(&supply.key);
    let recipe = manual.db.reactions.find(&supply.key).or_else(|| {
        let reagent = reagent?;
        manual
            .db
            .reactions
            .iter()
            .filter(|reaction| reaction.product_ids().any(|id| id == reagent))
            .min_by_key(|reaction| manual.progress.state(manual.knowledge, reaction))
    });
    let name = reagent
        .map(|id| manual.db.reagents.get(id).name.as_str())
        .unwrap_or_else(|| {
            if supply.key == "emp" {
                "EMP reaction"
            } else {
                supply.key.as_str()
            }
        });
    let amount = supply
        .amount
        .map(|amount| format!("{amount}  {name}"))
        .unwrap_or_else(|| name.to_string());
    pane.spawn(Node {
        flex_shrink: 0.0,
        min_height: px(44),
        ..manual_row()
    })
    .with_children(|row| {
        row.spawn(reference::words(manual.fonts, amount, 16.0, ACCENT, true));
        if let Some(recipe) = recipe {
            let button = manual_button(
                row,
                manual.fonts,
                format!("{name} recipe"),
                PanelAction::OpenIncidentRecipe(id, recipe.id, supply.amount),
                ButtonTone::Utility,
                false,
            );
            row.commands()
                .entity(button)
                .insert(ManualFocus::IncidentRecipe(recipe.id));
        }
    });
}

fn result_text(outcome: ArcOutcome) -> (&'static str, &'static str) {
    match outcome {
        ArcOutcome::PlotSucceeded => ("Incident closed", "The antagonist completed its objective."),
        ArcOutcome::StoppedUncaught => (
            "Theft prevented",
            "The cartridge stayed aboard. The operative escaped.",
        ),
        ArcOutcome::StoppedDirectly | ArcOutcome::StoppedByDepartments => (
            "Incident contained",
            "The station has confirmed the threat was stopped.",
        ),
    }
}

fn instruction(step: Step) -> (&'static str, &'static str) {
    match step {
        Step::FindGrowth => ("Find the reported growth", "Take a loaded spray tool and look for living tissue on floors, walls, and ceilings. Inspect a patch up close to see how it is attached."),
        Step::ClearPatch => ("Spray the thin patch", "Aim the cleaner at the patch itself. Thin growth clears with cleaner alone. Follow the thicker veins toward whatever is feeding it."),
        Step::OpenGrowth => ("Open the sheath with cleaner", "Spray the thick knot until the sheath draws back. Look for soft, exposed tissue before striking."),
        Step::StrikeGrowth => ("Strike the exposed tissue", "Close in and hit the soft tissue before the sheath grows back. Land another dose if it closes. Damage you already dealt will still count."),
        Step::FollowGrowth => ("Follow the feeding vein", "Look for the thicker growth the vein leads back to. Clearing a patch protects that area. Rupturing the core stops the spread across the station."),
        Step::FindWard => ("Locate another ritual site", "Review crew reports and the standing board. Department support orders can identify a site and the chemical family it responds to."),
        Step::TreatWard => ("Treat the reported site", "Hold the treatment and interact with the site. The example reagent below belongs to the treatment family. A different mixture from that family can also count toward the dose."),
        Step::StopDefender => ("Break the defender's ward", "The reported defender is holding a ward. Incapacitate the defender or free a bound resident from the Cult's hold to break it."),
        Step::PrepareRite => ("Prepare before opening the outer ward", "Bring enough seal chemistry to the altar. Interacting with the exposed outer ward starts the final rite and its countdown."),
        Step::SealRite => ("Apply the seal at the altar", "Hold the treatment and interact with the altar. Several applications can finish the dose. Make space around the altar if guards are blocking your approach."),
        Step::InspectClamp => ("Cut the unsigned clamp", "Interact with the clamp on the assay locker. The pairing tag can lead to outgoing freight. You can also move the cartridge to safety before it is taken."),
        Step::SecureLocker => ("Secure the assay cartridge", "Interact with the Bridge locker and pick up the cartridge. Check the Security case if you want to identify the person behind the tampering."),
        Step::SearchFreight => ("Search the tagged Cargo crate", "Interact with the tagged crate in outgoing freight. Pick up the cartridge if it is inside. Searching also gives Security a trace to investigate."),
        Step::RecoverCartridge => ("Intercept the stolen cartridge", "Check outgoing freight and follow any confirmed sighting of the carrier. Search a tagged crate as soon as Cargo reports it. If Security identifies the carrier, help them secure the operative."),
        Step::AnalyzeTraces => ("Analyze a trace for Security", "Take the actual trace sample delivered by Security. Analyze it, use the HPLC if the mixture needs separating, and print the matching report for Bex. Distinct, confident findings can authorize a quiet arrest."),
        Step::WorkWithSecurity => ("Check Security's case", "Keep any recovered cartridge aboard. Review Bex's evidence docket for samples or an identified suspect. When Security has grounds to act, a surrendered or incapacitated operative can be secured."),
        Step::SearchForVictim => ("Search the last reported area", "Look for the missing crew member. Finding them gives Medical a casualty to respond to and may reveal evidence at the scene."),
        Step::ExamineScrap => ("Examine the scrap at the scene", "Interact with the pale tissue scrap. A recovered victim can also tell you what happened. Either lead gives you grounds to confront the courier."),
        Step::FindCourier => ("Confront the courier", "Speak to the courier while the clue is fresh. If they have left Service, follow public reports toward Receiving."),
        Step::ReachHatch => ("Interrupt the hatch cycle", "Get close enough to catch the courier working the hatch. This can force a confrontation even if the victim is still in Medical."),
        Step::BringDownOrganism => ("Bring the revealed organism down", "Interrupt its escape and watch for its wind-up. The containment case and a supply of Ice are staged by Receiving. Bring them to the fight for the next step."),
        Step::ChillTissue => ("Chill the exposed knot", "Apply Ice or another chilling treatment to the knot while the organism is down. Wait for the tissue to turn stiff before striking."),
        Step::RuptureTissue => ("Strike the stiff knot", "Land strikes while the tissue is chilled. Reapply the chilling treatment if the knot warms up. Each successful tear counts toward opening it."),
        Step::SealTissue => ("Seal the tissue in the case", "Pick up the containment case by Receiving. Keep it in a hand and interact with the torn tissue."),
        Step::GainCoreAccess => ("Get access to the command core", "Fill the Bridge crew's authorization request at the lab, then use the core console. For immediate forced access, apply the listed access reagent to the core intake. That route provokes the seized fixtures."),
        Step::RunPurge => ("Run the current purge stage", "Use Begin purge or Run purge stage at the core console and stay near it. If you leave, a chemist can resume that stage from the console."),
        Step::CoolCore => ("Cool the core intake", "Apply the coolant to the core intake. Once the cooling requirement is met, return to the console to continue the purge."),
        Step::DropShield => ("Disrupt the core coupling", "Trigger an EMP close enough to reach the core. The status screen shows what the intake already contains if you want the reaction to happen inside it. Resume the purge when the coupling drops."),
        Step::ChooseReset => ("Choose Wipe or Restore", "Use the command core console to finish the purge."),
        Step::Lockdown => ("Wait for the station reset", "Get clear of the seized fixtures while Engineering resets the core."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recipe_return_follows_the_current_incident_or_falls_back_after_resolution() {
        let mut campaign = Campaign::new(AntagId::Blob, crate::arc::Mode::Chemist, 0);
        let id = campaign.sole().id;
        campaign.sole_mut().incident = Some(Incident {
            clue: "Reported growth".into(),
            place: "Maintenance".into(),
            step: Step::OpenGrowth,
            confirmed: false,
            progress: None,
            supplies: Vec::new(),
        });
        campaign.remember_incident(AntagId::Blob, id);
        let mut view = BookView::default();
        view.open_incident(id);
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../../assets/data/chem.reagents.ron"),
            include_str!("../../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let recipe = data.reactions.find("space_cleaner").unwrap().id;
        let origin = ManualOrigin::Incident {
            id,
            example: Some((recipe, Units::whole(7))),
        };
        view.open_manual_recipe(recipe, Some(origin));
        let mut mode = InteractionMode::ReadingBook(None);
        assert!(view.back_in_manual(&mut mode));
        assert_eq!(view.manual_focus, Some(ManualFocus::IncidentRecipe(recipe)));
        assert_eq!(view.manual.example, Some((recipe, Units::whole(7))));

        let mut app = App::new();
        app.insert_resource(campaign)
            .insert_resource(view)
            .add_systems(Update, update_selection);
        app.world_mut().spawn((LocalPlayer, mode));
        app.update();
        assert_eq!(app.world().resource::<BookView>().incident, Some(id));

        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .outcome = Some(ArcOutcome::StoppedDirectly);
        app.update();
        let roster = app.world().resource::<Campaign>();
        let book = app.world().resource::<BookView>();
        assert_eq!(
            Shelf::new(Some(roster), book).result,
            Some((id, ArcOutcome::StoppedDirectly))
        );

        let mut view = app.world_mut().resource_mut::<BookView>();
        view.open_manual_recipe(recipe, Some(origin));
        assert!(view.back_in_manual(&mut mode));
        app.update();
        assert_eq!(app.world().resource::<BookView>().tab, BookTab::Recipes);
    }
}
