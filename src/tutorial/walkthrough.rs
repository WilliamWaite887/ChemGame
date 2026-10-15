//! Speech bubbles the first time a lesson opens a machine, or for a stage
//! whose controls are off the bench: one step at a time, each pointing at the
//! control to press next.
use super::*;
use crate::{
    containers::{CarrySlot, InventorySlot},
    machines::MachineSlot,
    ui::{ButtonTone, PanelAction},
};
use bevy::ui::{CalculatedClip, ComputedNode, FocusPolicy, UiGlobalTransform};
use chem_sim::{ReactionId, ReagentId};

/// Progress through this session's walkthroughs. Lives on [`Runner`], so
/// restarting an exercise replays them and finishing a lesson does not.
#[derive(Default)]
pub(super) struct Walkthroughs {
    /// By index into [`WALKTHROUGHS`]: the current step, and which of its
    /// targets have been pressed since it began.
    progress: HashMap<usize, (usize, Vec<bool>)>,
    finished: HashSet<usize>,
    /// The one evaluated last frame. Presses are recorded against it, and a
    /// step that ends on closing the panel still sees the panel close.
    active: Option<usize>,
    /// A bubble is up; the panel's task strip stands down meanwhile.
    pub(super) showing: bool,
}

/// What the steps read, gathered once a frame.
struct Facts {
    mode: InteractionMode,
    kind: Option<MachineKind>,
    spot: Option<String>,
    /// A beaker the player carries that the panel can load or swap in.
    beaker: Option<CarrySlot>,
    /// What the claimed machine's first tray holds, if anything.
    loaded: Option<Units>,
    typing: bool,
    typed: Option<Units>,
    labelling: bool,
    recipe: Option<ReactionId>,
    powered: bool,
    target: f32,
    silicon: ReagentId,
    carbon: ReagentId,
    kelotane: ReagentId,
    kelotane_recipe: Option<ReactionId>,
}

enum Target {
    Button(fn(&PanelAction, &Facts) -> bool),
    /// Only the last match in reading order. The typed-amount transfer button
    /// sits after 5u, 10u and All, which can do exactly the same thing.
    LastButton(fn(&PanelAction, &Facts) -> bool),
    Slider,
    /// The Done key on the amount pad.
    NumpadDone,
    /// The Crew card while a wheel is open, otherwise the MENUS tab that
    /// names the key to hold for it.
    CrewOrMenus,
}

/// Where a walkthrough runs: at a machine's panel, or for one lesson stage.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Machine(MachineKind),
    Stage(Goal),
}

struct Step {
    text: &'static str,
    targets: &'static [Target],
    /// Given which targets have been pressed since the step began.
    done: fn(&Facts, &[bool]) -> bool,
}

fn all_pressed(_: &Facts, pressed: &[bool]) -> bool {
    pressed.iter().all(|p| *p)
}

const CARRIED: Target = Target::Button(
    |a, f| matches!(a, PanelAction::CarrySlotClicked(slot, true) if Some(*slot) == f.beaker),
);
const LOAD: Target = Target::Button(|a, _| matches!(a, PanelAction::LoadSlot(MachineSlot::A)));
const EJECT: Target = Target::Button(|a, _| matches!(a, PanelAction::Eject(MachineSlot::A)));
const AMOUNT_FIELD: Target = Target::Button(|a, _| matches!(a, PanelAction::FocusAmount));

const CHEMMASTER: &[Step] = &[
    Step {
        text: "Click the beaker you're carrying, then Load or Swap it into the machine.",
        targets: &[CARRIED, LOAD],
        done: |f, pressed| pressed[1] || f.beaker.is_none(),
    },
    Step {
        text: "Open the full recipe book.",
        targets: &[Target::Button(|a, _| matches!(a, PanelAction::OpenBook))],
        done: |f, _| matches!(f.mode, InteractionMode::ReadingBook(Some(_))),
    },
    Step {
        text: "Click your order to focus it. Every recipe that fills it glows.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::FocusOrder(_))
        })],
        done: all_pressed,
    },
    Step {
        text: "Open Kelotane to see what goes in.",
        targets: &[Target::Button(
            |a, f| matches!(a, PanelAction::OpenRecipe(r) if Some(*r) == f.kelotane_recipe),
        )],
        done: |f, _| f.recipe.is_some() && f.recipe == f.kelotane_recipe,
    },
    Step {
        text: "Close the book to get back to the machine.",
        targets: &[Target::Button(|a, _| matches!(a, PanelAction::CloseBook))],
        done: |f, _| matches!(f.mode, InteractionMode::UsingMachine(_)),
    },
    Step {
        text: "The order wants 10u, and Kelotane is equal parts. Set 5u.",
        targets: &[Target::Button(
            |a, _| matches!(a, PanelAction::SetAmount(u) if *u == Units::whole(5)),
        )],
        done: all_pressed,
    },
    Step {
        text: "Add Silicon and Carbon.",
        targets: &[
            Target::Button(|a, f| matches!(a, PanelAction::Dispense(r) if *r == f.silicon)),
            Target::Button(|a, f| matches!(a, PanelAction::Dispense(r) if *r == f.carbon)),
        ],
        done: all_pressed,
    },
    Step {
        text: "Eject your Kelotane.",
        targets: &[EJECT],
        done: all_pressed,
    },
];

const ANALYZER: &[Step] = &[
    Step {
        text: "Analyze the sample. Signatures you haven't recorded yet earn research points.",
        targets: &[Target::Button(|a, _| matches!(a, PanelAction::Analyze))],
        done: all_pressed,
    },
    Step {
        text: "Print the report. Security asks for one when they investigate.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::PrintReport(_))
        })],
        done: all_pressed,
    },
    Step {
        text: "Pick Kelotane's band, then Purify it. Purer medicine earns a better reward tier on an order.",
        targets: &[
            Target::Button(|a, f| matches!(a, PanelAction::SelectHplc(r) if *r == f.kelotane)),
            Target::Button(|a, f| matches!(a, PanelAction::Purify(r) if *r == f.kelotane)),
        ],
        done: |_, pressed| pressed[1],
    },
    Step {
        text: "Eject the purified sample.",
        targets: &[EJECT],
        done: all_pressed,
    },
];

const MIXER: &[Step] = &[
    Step {
        text: "Click here to type an exact amount.",
        targets: &[AMOUNT_FIELD],
        done: |f, _| f.typing || f.typed.is_some(),
    },
    Step {
        text: "Type 10 on the pad, then click Done.",
        targets: &[Target::NumpadDone],
        done: |f, _| f.typed.is_some() && !f.typing,
    },
    Step {
        text: "Send that much Kelotane into the chamber.",
        targets: &[Target::LastButton(|a, f| {
            matches!(a, PanelAction::ToBuffer(r, u, MachineSlot::A)
                if *r == f.kelotane && Some(*u) == f.typed)
        })],
        done: all_pressed,
    },
    Step {
        text: "Choose Bottle.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::Package(ContainerKind::Bottle))
        })],
        // On the press: Bottle is already the default.
        done: all_pressed,
    },
    Step {
        text: "Label the bottle: type a name, then press Enter.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::FocusPackageLabel)
        })],
        done: |f, pressed| pressed[0] && !f.labelling,
    },
    Step {
        text: "Package it.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::FinishPackage)
        })],
        done: all_pressed,
    },
    Step {
        text: "Close the Mixing Chamber.",
        targets: &[Target::Button(|a, _| matches!(a, PanelAction::Close))],
        done: |f, _| f.kind != Some(MachineKind::MixingChamber),
    },
];

/// The order's own page in the crew directory, reached through the menu wheel.
const DIRECTORY: &[Step] = &[Step {
    text: "Hold {menu_wheel} to open the menu wheel, point at Crew, and let go.",
    targets: &[Target::CrewOrMenus],
    done: |f, _| matches!(f.mode, InteractionMode::Social { .. }),
}];

const GRINDER: &[Step] = &[
    Step {
        text: "Click your empty beaker, then Load it to catch the extract.",
        targets: &[CARRIED, LOAD],
        done: |f, _| f.loaded.is_some() || f.beaker.is_none(),
    },
    Step {
        text: "Grind the Aloe into the beaker. Produce goes in the hopper with {interact}.",
        targets: &[Target::Button(|a, _| {
            matches!(a, PanelAction::Grind { .. })
        })],
        done: |f, _| f.loaded.is_some_and(|u| u.is_positive()),
    },
    Step {
        text: "Eject it. The extract still needs the Mixing Chamber.",
        targets: &[EJECT],
        done: all_pressed,
    },
];

const CHAMBER: &[Step] = &[
    Step {
        text: "Switch the chamber on.",
        targets: &[Target::Button(|a, _| matches!(a, PanelAction::TogglePower))],
        done: |f, _| f.powered,
    },
    Step {
        text: "Drag the target to 330 K.",
        targets: &[Target::Slider],
        done: |f, _| f.target >= 325.0,
    },
    Step {
        text: "Wait for the reading to pass 325 K, then eject the sample.",
        targets: &[EJECT],
        done: all_pressed,
    },
];

/// Each machine is walked through in the lesson that introduces it.
const WALKTHROUGHS: &[(&str, At, &[Step])] = &[
    ("request", At::Stage(Goal::Directory), DIRECTORY),
    (
        "batch",
        At::Machine(MachineKind::ChemMaster5000),
        CHEMMASTER,
    ),
    ("mistake", At::Machine(MachineKind::Analyzer), ANALYZER),
    ("delivery", At::Machine(MachineKind::MixingChamber), MIXER),
    ("extraction", At::Machine(MachineKind::Grinder), GRINDER),
    (
        "thermal",
        At::Machine(MachineKind::ReactionChamber),
        CHAMBER,
    ),
];

fn facts(world: &mut World) -> Option<Facts> {
    let (player, mode) = world
        .query_filtered::<(Entity, &InteractionMode), With<LocalPlayer>>()
        .iter(world)
        .next()
        .map(|(e, m)| (e, *m))?;
    let machine = mode.claimed_machine();
    let beaker = world
        .query::<(&InventorySlot, &Container)>()
        .iter(world)
        .filter(|(slot, c)| {
            slot.owner == player
                && matches!(c.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker)
        })
        .map(|(slot, _)| slot.slot)
        .min_by_key(|slot| !slot.is_hand());
    let loaded = machine.and_then(|m| {
        world
            .query::<(&Container, &InSlot)>()
            .iter(world)
            .find(|(_, slot)| slot.0 == m)
            .map(|(c, _)| c.solution.total_volume())
    });
    let thermostat = machine
        .and_then(|m| world.get::<crate::machines::Thermostat>(m))
        .copied()
        .unwrap_or_default();
    let amount = world.get_resource::<crate::ui::mixing::AmountDraft>();
    let db = world.get_resource::<crate::chem_data::ChemDb>()?;
    Some(Facts {
        mode,
        kind: machine
            .and_then(|m| world.get::<Machine>(m))
            .map(|m| m.kind),
        spot: machine
            .and_then(|m| world.get::<crate::lab::MachineSpotId>(m))
            .map(|s| s.0.clone()),
        beaker,
        loaded,
        typing: amount.is_some_and(|a| a.editing),
        typed: amount.and_then(|a| a.units()),
        labelling: world
            .get_resource::<crate::ui::mixing::PackagingDraft>()
            .is_some_and(|d| d.editing),
        recipe: crate::ui::visible_recipe(world),
        powered: thermostat.powered,
        target: thermostat.target.0,
        silicon: db.reagent("silicon"),
        carbon: db.reagent("carbon"),
        kelotane: db.reagent("kelotane"),
        kelotane_recipe: db.reactions.find("kelotane").map(|r| r.id),
    })
}

/// Starts and advances the walkthrough at the claimed machine. Returns it
/// while it still has a step to show.
fn drive(runner: &mut Runner, lessons: &Lessons, f: &Facts) -> Option<usize> {
    let stage = lessons
        .0
        .iter()
        .find(|l| l.id == runner.lesson)
        .and_then(|l| l.stages.get(runner.stage));
    let focus = stage.map(|s| s.focus.as_str());
    let goal = stage.map(|s| s.goal);
    let lesson = runner.lesson.as_str();
    let walk = &mut runner.walkthroughs;
    let start = |walk: &mut Walkthroughs, i: usize| {
        if !walk.finished.contains(&i) && !walk.progress.contains_key(&i) {
            let first = &WALKTHROUGHS[i].2[0];
            walk.progress
                .insert(i, (0, vec![false; first.targets.len()]));
        }
    };
    let here = f.kind.and_then(|kind| {
        let at = At::Machine(kind);
        // One already under way carries on whatever the lesson: adding the
        // second reagent finishes the batch lesson, and its Eject is still to come.
        if let Some(i) = walk
            .progress
            .keys()
            .copied()
            .find(|i| WALKTHROUGHS[*i].1 == at)
        {
            return Some(i);
        }
        let i = WALKTHROUGHS
            .iter()
            .position(|(l, a, _)| *l == lesson && *a == at)?;
        // Only at a stage about this very machine: the batch lesson sends the
        // player for two beakers before its ChemMaster stage begins.
        if matches!(f.mode, InteractionMode::UsingMachine(_))
            && focus.is_some()
            && focus == f.spot.as_deref()
        {
            start(walk, i);
        }
        Some(i)
    });
    // A stage's own walkthrough lasts exactly as long as its stage.
    let staged = goal.and_then(|goal| {
        WALKTHROUGHS
            .iter()
            .position(|(l, a, _)| *l == lesson && *a == At::Stage(goal))
    });
    let current = match (here, staged) {
        (Some(i), _) => Some(i),
        (None, Some(i)) => {
            start(walk, i);
            Some(i)
        }
        (None, None) if f.kind.is_none() => walk.active,
        (None, None) => None,
    }
    .filter(|i| walk.progress.contains_key(i));
    walk.active = None;
    let i = current?;
    let steps = WALKTHROUGHS[i].2;
    loop {
        let (step, pressed) = walk.progress.get_mut(&i)?;
        if !(steps[*step].done)(f, pressed) {
            break;
        }
        *step += 1;
        if *step == steps.len() {
            walk.progress.remove(&i);
            walk.finished.insert(i);
            return None;
        }
        *pressed = vec![false; steps[*step].targets.len()];
    }
    walk.active = Some(i);
    Some(i)
}

fn press(walk: &mut Walkthroughs, i: usize, action: &PanelAction, f: &Facts) {
    let Some((step, pressed)) = walk.progress.get_mut(&i) else {
        return;
    };
    for (flag, target) in pressed.iter_mut().zip(WALKTHROUGHS[i].2[*step].targets) {
        if let Target::Button(matches) | Target::LastButton(matches) = target {
            *flag |= matches(action, f);
        }
    }
}

/// Runs after UI focus and before any panel rebuild can despawn the button
/// that was pressed. Filters presses the way `handle_panel_clicks` does.
pub(super) fn record_presses(
    world: &mut World,
    activation: &mut bevy::ecs::system::SystemState<crate::menu::ControlActivation<'static>>,
) {
    let Some(i) = world
        .get_resource::<Runner>()
        .and_then(|r| r.walkthroughs.active)
    else {
        return;
    };
    let pressed: Vec<_> = world
        .query_filtered::<(Entity, &Interaction, &PanelAction, Option<&ButtonTone>), Changed<Interaction>>()
        .iter(world)
        .filter(|(_, i, _, tone)| {
            **i == Interaction::Pressed && *tone != Some(&ButtonTone::Disabled)
        })
        .map(|(e, _, a, _)| (e, a.clone()))
        .collect();
    if pressed.is_empty() {
        return;
    }
    let pressed: Vec<_> = {
        let Ok(activation) = activation.get(world) else {
            return;
        };
        pressed
            .into_iter()
            .filter(|(e, _)| activation.accepts(*e))
            .map(|(_, a)| a)
            .collect()
    };
    let Some(f) = facts(world) else {
        return;
    };
    let mut runner = world.resource_mut::<Runner>();
    for action in &pressed {
        press(&mut runner.walkthroughs, i, action, &f);
    }
}

#[derive(Component)]
struct Bubble {
    content: String,
}
#[derive(Component)]
struct BubbleText;
#[derive(Component)]
struct Arrow;
#[derive(Component)]
struct Outline;

use super::guidance::ACCENT;

pub(super) fn update(world: &mut World) {
    let Some(mut runner) = world.remove_resource::<Runner>() else {
        return;
    };
    let current = facts(world).and_then(|f| {
        let i = drive(&mut runner, world.resource::<Lessons>(), &f)?;
        Some((i, f))
    });
    let paused = world
        .get_resource::<crate::settings::Paused>()
        .is_some_and(|p| p.0);
    let shown = current
        .filter(|(i, f)| {
            !paused
                && match WALKTHROUGHS[*i].1 {
                    At::Machine(_) => matches!(
                        f.mode,
                        InteractionMode::UsingMachine(_) | InteractionMode::ReadingBook(Some(_))
                    ),
                    At::Stage(_) => f.mode.is_roaming(),
                }
        })
        .map(|(i, f)| {
            let (step, pressed) = &runner.walkthroughs.progress[&i];
            let bob = matches!(WALKTHROUGHS[i].1, At::Machine(_));
            (&WALKTHROUGHS[i].2[*step], pressed.clone(), f, bob)
        });
    runner.walkthroughs.showing = shown.is_some();
    world.insert_resource(runner);
    draw(world, shown);
}

fn draw(world: &mut World, shown: Option<(&'static Step, Vec<bool>, Facts, bool)>) {
    let bubble = world
        .query_filtered::<Entity, With<Bubble>>()
        .iter(world)
        .next();
    let outlines: Vec<_> = world
        .query_filtered::<Entity, With<Outline>>()
        .iter(world)
        .collect();
    let viewport = viewport(world);
    let (Some((step, pressed, f, bob)), Some(viewport)) = (shown, viewport) else {
        for e in bubble.into_iter().chain(outlines) {
            world.entity_mut(e).insert(Visibility::Hidden);
        }
        return;
    };
    // Controls still to press glow; the arrow goes to the first of them. If
    // none is on screen (a selection was put back down), fall back to any.
    let mut lit = Vec::new();
    let mut fallback = None;
    for (target, done) in step.targets.iter().zip(&pressed) {
        let found = rects(world, target, &f);
        if *done {
            fallback = fallback.or(found.first().copied());
        } else {
            lit.extend(found);
        }
    }
    if lit.is_empty() {
        lit.extend(fallback);
    }
    let aim = lit.first().copied();

    let bubble = bubble.unwrap_or_else(|| spawn_bubble(world));
    let content = world
        .get_resource::<crate::settings::Settings>()
        .map_or_else(
            || step.text.to_string(),
            |settings| {
                crate::textbook::expand_for_input(
                    step.text,
                    settings,
                    world.get_resource::<crate::local_input::presentation::InstructionBindings>(),
                )
            },
        );
    if world
        .get::<Bubble>(bubble)
        .is_some_and(|b| b.content != content)
    {
        // Measured next frame, once layout has wrapped the new text.
        world.entity_mut(bubble).insert((
            Bubble {
                content: content.clone(),
            },
            Visibility::Hidden,
        ));
        let text = world
            .query_filtered::<(Entity, &ChildOf), With<BubbleText>>()
            .iter(world)
            .find(|(_, parent)| parent.parent() == bubble)
            .map(|(e, _)| e);
        if let Some(text) = text {
            world.entity_mut(text).insert(Text::new(content));
        }
        for e in outlines {
            world.entity_mut(e).insert(Visibility::Hidden);
        }
        return;
    }
    let size = world
        .get::<ComputedNode>(bubble)
        .map_or(Vec2::ZERO, |n| n.size() * n.inverse_scale_factor());
    let position = aim
        .and_then(|target| {
            // Off the amount pad too: it covers the panel while it is up.
            let mut avoid = lit.clone();
            avoid.extend(placed::<crate::local_input::text_entry::KeyboardRoot>(
                world,
                |_| true,
            ));
            beside(target, size, viewport, &avoid)
        })
        .unwrap_or(Vec2::new((viewport.x - size.x) * 0.5, 24.0));
    // A slow bob catches the eye across a busy machine panel.
    let elapsed = world.resource::<Time>().elapsed_secs();
    let position = if bob {
        position + Vec2::Y * (elapsed * 3.0).sin() * 3.0
    } else {
        position
    };
    if let Some(mut node) = world.get_mut::<Node>(bubble) {
        node.left = px(position.x);
        node.top = px(position.y);
    }
    world
        .entity_mut(bubble)
        .insert((Visibility::Visible, super::guidance::glow(elapsed)));
    let arrow = world
        .query_filtered::<(Entity, &ChildOf), With<Arrow>>()
        .iter(world)
        .find(|(_, parent)| parent.parent() == bubble)
        .map(|(e, _)| e);
    if let Some(arrow) = arrow {
        if let Some(target) = aim {
            let centre = position + size * 0.5;
            let end = centre.clamp(target.min, target.max);
            super::guidance::pointer(world, arrow, position, size, end);
            world.entity_mut(arrow).insert(Visibility::Inherited);
        } else {
            world.entity_mut(arrow).insert(Visibility::Hidden);
        }
    }

    let pulse = 0.65 + 0.35 * (elapsed * 5.0).sin();
    for (index, rect) in lit.iter().enumerate() {
        let entity = outlines
            .get(index)
            .copied()
            .unwrap_or_else(|| spawn_outline(world));
        let rect = rect.inflate(3.0);
        world.entity_mut(entity).insert((
            Node {
                position_type: PositionType::Absolute,
                left: px(rect.min.x),
                top: px(rect.min.y),
                width: px(rect.width()),
                height: px(rect.height()),
                border: UiRect::all(px(3)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BorderColor::all(ACCENT.with_alpha(pulse)),
            Visibility::Visible,
        ));
    }
    for e in outlines.into_iter().skip(lit.len()) {
        world.entity_mut(e).insert(Visibility::Hidden);
    }
}

/// Every on-screen match, in reading order.
fn rects(world: &mut World, target: &Target, f: &Facts) -> Vec<Rect> {
    use crate::local_input::{text_entry::KeyboardKey, Action, WheelChoice};
    let mut found = match target {
        Target::Button(matches) | Target::LastButton(matches) => {
            placed::<PanelAction>(world, |a| matches(a, f))
        }
        Target::Slider => placed::<crate::ui::TempSlider>(world, |_| true),
        Target::NumpadDone => placed::<KeyboardKey>(world, |k| matches!(k, KeyboardKey::Submit)),
        Target::CrewOrMenus => {
            let crew = placed::<WheelChoice>(world, |c| c.0 == Action::Crew);
            if crew.is_empty() {
                placed::<crate::ui::MenusTab>(world, |_| true)
            } else {
                crew
            }
        }
    };
    found.sort_by(|a, b| {
        a.min
            .y
            .total_cmp(&b.min.y)
            .then(a.min.x.total_cmp(&b.min.x))
    });
    if matches!(target, Target::LastButton(_)) {
        found.drain(..found.len().saturating_sub(1));
    }
    found
}

fn placed<C: Component>(world: &mut World, keep: impl Fn(&C) -> bool) -> Vec<Rect> {
    world
        .query::<(
            &C,
            &ComputedNode,
            &UiGlobalTransform,
            &InheritedVisibility,
            Option<&CalculatedClip>,
        )>()
        .iter(world)
        .filter(|(c, ..)| keep(c))
        .filter_map(|(_, node, at, seen, clip)| on_screen(node, at, seen, clip))
        .collect()
}

/// In UI units, cut to the scroll pane showing it. A control scrolled out of
/// sight keeps a sliver at the pane's edge, so the arrow says which way to go.
fn on_screen(
    node: &ComputedNode,
    at: &UiGlobalTransform,
    seen: &InheritedVisibility,
    clip: Option<&CalculatedClip>,
) -> Option<Rect> {
    if !seen.get() || node.size().min_element() <= 0.0 {
        return None;
    }
    let scale = node.inverse_scale_factor();
    let rect = Rect::from_center_size(at.translation * scale, node.size() * scale);
    let Some(clip) = clip else {
        return Some(rect);
    };
    let pane = Rect {
        min: clip.clip.min * scale,
        max: clip.clip.max * scale,
    };
    let cut = rect.intersect(pane);
    Some(if cut.is_empty() {
        Rect::from_center_size(rect.center().clamp(pane.min, pane.max), Vec2::splat(6.0))
    } else {
        cut
    })
}

/// Above, below, right or left of the control: never over it, nor over
/// another control that is lit.
fn beside(target: Rect, size: Vec2, viewport: Vec2, lit: &[Rect]) -> Option<Vec2> {
    const GAP: f32 = 28.0;
    let centre = target.center();
    let furthest = (viewport - size - Vec2::splat(8.0)).max(Vec2::splat(8.0));
    [
        Vec2::new(centre.x - size.x * 0.5, target.min.y - GAP - size.y),
        Vec2::new(centre.x - size.x * 0.5, target.max.y + GAP),
        Vec2::new(target.max.x + GAP, centre.y - size.y * 0.5),
        Vec2::new(target.min.x - GAP - size.x, centre.y - size.y * 0.5),
    ]
    .into_iter()
    .map(|p| p.clamp(Vec2::splat(8.0), furthest))
    .find(|p| {
        let rect = Rect::from_corners(*p, *p + size);
        lit.iter()
            .all(|other| rect.intersect(other.inflate(4.0)).is_empty())
    })
}

fn viewport(world: &mut World) -> Option<Vec2> {
    let size = world
        .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|w| Vec2::new(w.width(), w.height()))?;
    Some(size / world.get_resource::<UiScale>().map_or(1.0, |s| s.0))
}

fn spawn_bubble(world: &mut World) -> Entity {
    let bubble = world
        .spawn((
            Bubble {
                content: String::new(),
            },
            crate::until_we_leave_the_lab(),
            // Over the wheel (900) and the amount pad (1000) it points into.
            GlobalZIndex(1010),
            super::guidance::bubble(),
        ))
        .id();
    world.spawn((BubbleText, super::guidance::bubble_text(), ChildOf(bubble)));
    // The tether's parts are laid out from the bubble's corner.
    world.spawn((
        Arrow,
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            ..default()
        },
        Pickable::IGNORE,
        FocusPolicy::Pass,
        ChildOf(bubble),
    ));
    bubble
}

fn spawn_outline(world: &mut World) -> Entity {
    world
        .spawn((
            Outline,
            crate::until_we_leave_the_lab(),
            GlobalZIndex(1009),
            Node::default(),
            Pickable::IGNORE,
            FocusPolicy::Pass,
        ))
        .id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::Hand;

    fn at(kind: MachineKind, spot: &str) -> Facts {
        Facts {
            mode: InteractionMode::UsingMachine(Entity::PLACEHOLDER),
            kind: Some(kind),
            spot: Some(spot.into()),
            beaker: Some(CarrySlot::Hand(Hand::Right)),
            loaded: Some(Units::whole(0)),
            typing: false,
            typed: None,
            labelling: false,
            recipe: None,
            powered: false,
            target: 293.0,
            silicon: ReagentId(1),
            carbon: ReagentId(2),
            kelotane: ReagentId(3),
            kelotane_recipe: Some(ReactionId(7)),
        }
    }

    #[test]
    fn chemmaster_walkthrough_waits_for_two_beakers_then_runs_once_per_session() {
        let lessons = Lessons::default();
        let chem = WALKTHROUGHS
            .iter()
            .position(|(_, at, _)| *at == At::Machine(MachineKind::ChemMaster5000))
            .unwrap();
        let mut runner = Runner::new("batch".into());
        let mut f = at(MachineKind::ChemMaster5000, "chemmaster5000.a");
        let step = |r: &Runner| r.walkthroughs.progress.get(&chem).map(|p| p.0);
        let click = |r: &mut Runner, f: &Facts, action: PanelAction| {
            press(&mut r.walkthroughs, chem, &action, f);
            drive(r, &lessons, f)
        };
        assert_eq!(
            drive(&mut runner, &lessons, &f),
            None,
            "the first stage sends the player for two beakers, not to the machine"
        );
        runner.stage = 1;
        assert_eq!(drive(&mut runner, &lessons, &f), Some(chem));
        assert_eq!(step(&runner), Some(0));
        click(&mut runner, &f, PanelAction::LoadSlot(MachineSlot::A));
        assert_eq!(step(&runner), Some(1));
        f.mode = InteractionMode::ReadingBook(Some(Entity::PLACEHOLDER));
        drive(&mut runner, &lessons, &f);
        assert_eq!(step(&runner), Some(2));
        click(
            &mut runner,
            &f,
            PanelAction::FocusOrder(Entity::PLACEHOLDER),
        );
        assert_eq!(step(&runner), Some(3));
        f.recipe = f.kelotane_recipe;
        drive(&mut runner, &lessons, &f);
        assert_eq!(step(&runner), Some(4));
        f.mode = InteractionMode::UsingMachine(Entity::PLACEHOLDER);
        drive(&mut runner, &lessons, &f);
        assert_eq!(step(&runner), Some(5));
        click(&mut runner, &f, PanelAction::Dispense(f.silicon));
        assert_eq!(step(&runner), Some(5), "only the step's own control counts");
        click(&mut runner, &f, PanelAction::SetAmount(Units::whole(5)));
        click(&mut runner, &f, PanelAction::Dispense(f.silicon));
        assert_eq!(step(&runner), Some(6), "both reagents are needed");
        click(&mut runner, &f, PanelAction::Dispense(f.carbon));
        assert_eq!(step(&runner), Some(7));
        // 10u of Kelotane completes the lesson before the beaker comes out.
        runner.lesson = "delivery".into();
        runner.stage = 0;
        assert_eq!(
            drive(&mut runner, &lessons, &f),
            Some(chem),
            "the Eject bubble outlives the batch lesson"
        );
        assert_eq!(
            click(&mut runner, &f, PanelAction::Eject(MachineSlot::A)),
            None
        );
        assert_eq!(
            drive(&mut runner, &lessons, &f),
            None,
            "reopening does not repeat it"
        );
        let mut restarted = Runner::new("batch".into());
        restarted.stage = 1;
        assert_eq!(drive(&mut restarted, &lessons, &f), Some(chem));
    }

    #[test]
    fn closing_the_panel_finishes_a_walkthrough_that_ends_on_close() {
        let lessons = Lessons::default();
        let mut runner = Runner::new("delivery".into());
        let mixer = WALKTHROUGHS
            .iter()
            .position(|(_, at, _)| *at == At::Machine(MachineKind::MixingChamber))
            .unwrap();
        let f = at(MachineKind::MixingChamber, "mixer.a");
        assert_eq!(drive(&mut runner, &lessons, &f), Some(mixer));
        runner
            .walkthroughs
            .progress
            .insert(mixer, (MIXER.len() - 1, vec![false]));
        let mut roaming = at(MachineKind::MixingChamber, "mixer.a");
        roaming.mode = InteractionMode::Roaming;
        roaming.kind = None;
        roaming.spot = None;
        assert_eq!(drive(&mut runner, &lessons, &roaming), None);
        assert!(runner.walkthroughs.finished.contains(&mixer));
    }

    #[test]
    fn the_directory_bubble_lasts_as_long_as_its_stage() {
        let lessons = Lessons::default();
        let mut runner = Runner::new("request".into());
        let mut f = at(MachineKind::ChemMaster5000, "");
        f.mode = InteractionMode::Roaming;
        f.kind = None;
        f.spot = None;
        assert_eq!(
            drive(&mut runner, &lessons, &f),
            None,
            "not before the stage"
        );
        runner.stage = 2;
        assert_eq!(drive(&mut runner, &lessons, &f), Some(0));
        f.mode = InteractionMode::Social {
            machine: None,
            return_to_book: false,
        };
        assert_eq!(drive(&mut runner, &lessons, &f), None);
        assert!(runner.walkthroughs.finished.contains(&0));
    }
}
