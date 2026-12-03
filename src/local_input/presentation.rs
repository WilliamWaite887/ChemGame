//! Steam glyphs live outside the game's asset directory. Only paths returned by
//! Steam's action-origin API enter this bounded, dedicated PNG loader.
use super::*;
use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
use std::collections::{BTreeMap, HashMap};

#[derive(Component)]
pub(crate) struct OpenSteamBindings;
#[derive(Component)]
struct BindingStatus;
#[derive(Component)]
struct PromptRoot;
#[derive(Resource, Default)]
struct PromptState {
    signature: String,
    images: HashMap<String, Option<Handle<Image>>>,
    status: String,
}

/// Text instructions use the same current controller origins as the prompt bar.
/// An empty map leaves keyboard tokens for the ordinary binding formatter.
#[derive(Resource, Default, PartialEq, Eq)]
pub(crate) struct InstructionBindings(BTreeMap<&'static str, String>);
pub(crate) fn binding_label(
    token: &str,
    keyboard: KeyCode,
    labels: Option<&InstructionBindings>,
) -> String {
    labels
        .and_then(|labels| labels.0.get(token))
        .cloned()
        .unwrap_or_else(|| crate::settings::key_label(keyboard))
}

pub(crate) fn combine_hands_label(labels: Option<&InstructionBindings>) -> &str {
    labels
        .and_then(|labels| labels.0.get("{combine_hands}"))
        .map_or("Right-click", String::as_str)
}

impl InstructionBindings {
    fn controller(origins: &BTreeMap<Action, (String, String)>) -> Self {
        let label = |action| {
            origins
                .get(&action)
                .map(|(_, name)| name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| fallback(action))
                .to_owned()
        };
        let mut labels = BTreeMap::new();
        for (token, action) in [
            ("{interact}", Action::Interact),
            ("{inspect}", Action::Inspect),
            ("{book}", Action::Book),
            ("{pause}", Action::Pause),
            ("{back}", Action::Back),
            ("{switch}", Action::SwitchHand),
            ("{combine_hands}", Action::CombineHands),
            // The Y wheel carries the menus on a controller; the MENUS tab
            // names it rather than the keyboard-only menu wheel.
            ("{menu_wheel}", Action::Wheel),
            ("{pack_wheel}", Action::PackWheel),
        ] {
            labels.insert(token, label(action));
        }
        labels.insert(
            "{pack}",
            [
                Action::PackSlot1,
                Action::PackSlot2,
                Action::PackSlot3,
                Action::PackSlot4,
            ]
            .map(label)
            .join(" / "),
        );
        for (token, action, entry) in [
            ("{social}", Action::Crew, "Crew"),
            ("{label}", Action::Label, "Label"),
            ("{drop}", Action::Drop, "Drop"),
            ("{drink}", Action::Drink, "Drink"),
            ("{apply}", Action::Apply, "Apply"),
        ] {
            let direct = origins
                .get(&action)
                .map(|(_, name)| name)
                .filter(|name| !name.is_empty());
            labels.insert(
                token,
                direct
                    .cloned()
                    .unwrap_or_else(|| format!("{} > {entry}", label(Action::Wheel))),
            );
        }
        Self(labels)
    }
}
fn instruction_bindings(
    frame: Res<LocalInputFrame>,
    backend: Res<steam::SteamInputBackend>,
    mut labels: ResMut<InstructionBindings>,
) {
    let next = if frame.controller == ControllerSource::None {
        InstructionBindings::default()
    } else {
        InstructionBindings::controller(&backend.glyphs)
    };
    if *labels != next {
        *labels = next;
    }
}

pub(super) struct InputPresentationPlugin;
impl Plugin for InputPresentationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PromptState>()
            .init_resource::<InstructionBindings>()
            .add_systems(PreUpdate, instruction_bindings.after(InputSet::Sample))
            .add_systems(Update, (binding_clicks, show_prompts).chain());
    }
}

pub(crate) fn binding_button(parent: &mut ChildSpawnerCommands) {
    parent.spawn(crate::ui::button(
        "Steam controller bindings",
        OpenSteamBindings,
    ));
    parent.spawn((
        crate::ui::label(
            "Steam controls controller remapping. Keyboard bindings are below.",
            14.0,
            crate::ui::TEXT_DIM,
        ),
        BindingStatus,
    ));
}
fn binding_clicks(
    buttons: Query<&Interaction, (With<OpenSteamBindings>, Changed<Interaction>)>,
    backend: Res<steam::SteamInputBackend>,
    mut state: ResMut<PromptState>,
    mut labels: Query<&mut Text, With<BindingStatus>>,
) {
    if buttons
        .iter()
        .any(|interaction| *interaction == Interaction::Pressed)
    {
        state.status = if backend.open_binding_panel() {
            "Controller bindings opened in Steam."
        } else {
            "Connect a controller and launch through Steam to edit its bindings."
        }
        .into();
    }
    if !state.status.is_empty() {
        for mut label in &mut labels {
            label.0.clone_from(&state.status);
        }
    }
}
fn glyph(path: &str, assets: &mut Assets<Image>) -> Option<Handle<Image>> {
    let path = std::path::Path::new(path);
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 1_048_576 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    let image = Image::from_buffer(
        &data,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        default(),
    )
    .ok()?;
    if image.width() > 1024 || image.height() > 1024 {
        return None;
    }
    Some(assets.add(image))
}
fn fallback(action: Action) -> &'static str {
    match action {
        Action::Interact | Action::Confirm => "A / South",
        Action::Back => "B / East",
        Action::Inspect | Action::TextEntry => "X / West",
        Action::Wheel => "Y / North",
        Action::Book => "View",
        Action::Pause => "Menu",
        Action::PreviousTab => "LB",
        Action::NextTab => "RB",
        Action::PackSlot1 => "D-pad Up",
        Action::PackSlot2 => "D-pad Right",
        Action::PackSlot3 => "D-pad Down",
        Action::PackSlot4 => "D-pad Left",
        // The bundled Steam configs bind it to the left bumper in gameplay.
        Action::SwitchHand => "LB",
        Action::CombineHands => "RB",
        Action::PackWheel => "Right stick click",
        _ => "Controller",
    }
}

fn prompts(context: Context) -> &'static [(Action, &'static str)] {
    match context {
        Context::Roaming => &[
            (Action::Interact, "Use"),
            (Action::Inspect, "Inspect"),
            (Action::Wheel, "Actions"),
            (Action::Book, "Book"),
            (Action::Pause, "Pause"),
        ],
        Context::Panels => &[
            (Action::Confirm, "Choose"),
            (Action::Back, "Back"),
            (Action::Book, "Book"),
            (Action::PreviousTab, "Previous tab"),
            (Action::NextTab, "Next tab"),
        ],
        Context::Editing => &[
            (Action::Confirm, "Choose / submit"),
            (Action::Back, "Cancel"),
            (Action::TextEntry, "Keyboard"),
        ],
        Context::Wheel => &[(Action::Confirm, "Use selected"), (Action::Back, "Cancel")],
        Context::Menu => &[(Action::Confirm, "Choose"), (Action::Back, "Back")],
        Context::Blocked => &[],
        Context::Rebinding => &[(Action::Back, "Cancel key binding")],
    }
}
fn show_prompts(
    mut commands: Commands,
    frame: Res<LocalInputFrame>,
    backend: Res<steam::SteamInputBackend>,
    mut state: ResMut<PromptState>,
    images: Option<ResMut<Assets<Image>>>,
    roots: Query<Entity, With<PromptRoot>>,
) {
    let wanted = if frame.controller == ControllerSource::None {
        &[][..]
    } else {
        prompts(frame.context)
    };
    let origins: BTreeMap<_, _> = wanted
        .iter()
        .filter_map(|(action, _)| backend.glyphs.get(action).map(|g| (*action, g.clone())))
        .collect();
    let signature = format!("{:?}:{:?}:{origins:?}", frame.controller, frame.context);
    if signature == state.signature {
        return;
    }
    state.signature = signature;
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    if wanted.is_empty() {
        return;
    }
    if state.images.len() > 128 {
        state.images.clear();
    }
    if let Some(mut images) = images {
        for (path, _) in origins.values() {
            state
                .images
                .entry(path.clone())
                .or_insert_with(|| glyph(path, &mut images));
        }
    }
    commands
        .spawn((
            PromptRoot,
            GlobalZIndex(1100),
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                left: px(12),
                right: px(12),
                bottom: px(6),
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(14),
                row_gap: px(2),
                justify_content: JustifyContent::Center,
                ..default()
            },
        ))
        .with_children(|root| {
            for (action, label) in wanted {
                root.spawn((crate::ui::row(), Pickable::IGNORE))
                    .with_children(|row| {
                        let origin = origins.get(action);
                        if let Some(handle) = origin
                            .and_then(|(path, _)| state.images.get(path))
                            .and_then(|image| image.as_ref())
                        {
                            row.spawn((
                                ImageNode::new(handle.clone()),
                                Node {
                                    width: px(24),
                                    height: px(24),
                                    ..default()
                                },
                                Pickable::IGNORE,
                            ));
                            row.spawn((
                                crate::ui::label(*label, 14.0, crate::ui::TEXT),
                                Pickable::IGNORE,
                            ));
                        } else {
                            let binding = origin
                                .map(|(_, text)| text.as_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| fallback(*action));
                            row.spawn((
                                crate::ui::label(
                                    format!("{binding}: {label}"),
                                    14.0,
                                    crate::ui::TEXT,
                                ),
                                Pickable::IGNORE,
                            ));
                        }
                    });
            }
        });
}

#[cfg(test)]
mod instruction_tests {
    use super::*;
    #[test]
    fn instructions_follow_remaps_and_keep_wheel_only_actions_discoverable() {
        let mut origins = BTreeMap::new();
        origins.insert(Action::Interact, (String::new(), "Right bumper".into()));
        origins.insert(Action::Wheel, (String::new(), "Left grip".into()));
        let labels = InstructionBindings::controller(&origins);
        assert_eq!(
            binding_label("{interact}", KeyCode::KeyJ, Some(&labels)),
            "Right bumper"
        );
        assert_eq!(binding_label("{interact}", KeyCode::KeyJ, None), "J");
        assert_eq!(
            binding_label("{drop}", KeyCode::KeyQ, Some(&labels)),
            "Left grip > Drop"
        );
        assert_eq!(binding_label("{switch}", KeyCode::Tab, Some(&labels)), "LB");
        origins.insert(Action::Drop, (String::new(), "Right grip".into()));
        assert_eq!(
            binding_label(
                "{drop}",
                KeyCode::KeyQ,
                Some(&InstructionBindings::controller(&origins))
            ),
            "Right grip"
        );
    }
}
