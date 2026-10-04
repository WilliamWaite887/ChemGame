//! Text fields share Unicode editing, Steam OSK lifetime and a fallback keyboard.
use super::*;
use bevy::input::{keyboard::KeyboardInput, ButtonState};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Label(Entity),
    Packaging(Entity),
    Search,
    SaveName,
    NewCareerName,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Submit,
    Cancel,
}

#[derive(Default)]
struct Session {
    id: u64,
    target: Option<Target>,
    text: String,
    original: String,
    cursor: usize,
    limit: usize,
    outcome: Option<Outcome>,
    requested: bool,
    steam_open: bool,
    fallback: bool,
    shifted: bool,
    physical_edit: bool,
}
impl Session {
    fn insert(&mut self, text: &str) {
        self.cursor = boundary(&self.text, self.cursor);
        let room = self.limit.saturating_sub(self.text.chars().count());
        // Control characters only: every remaining field is free text, so the
        // filter that used to narrow an address to IP syntax has no target
        // left to narrow.
        let value: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(room)
            .collect();
        self.text.insert_str(self.cursor, &value);
        self.cursor += value.len();
    }
    fn key(&mut self, key: KeyCode, text: Option<&str>) {
        self.cursor = boundary(&self.text, self.cursor);
        match key {
            KeyCode::Enter | KeyCode::NumpadEnter => self.finish(Outcome::Submit),
            KeyCode::Escape => self.finish(Outcome::Cancel),
            KeyCode::Tab if matches!(self.target, Some(Target::Packaging(_))) => {
                self.finish(Outcome::Cancel)
            }
            KeyCode::Tab => {}
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::ArrowLeft | KeyCode::Backspace => {
                if let Some((at, _)) = self.text[..self.cursor].char_indices().next_back() {
                    if key == KeyCode::Backspace {
                        self.text.replace_range(at..self.cursor, "");
                    }
                    self.cursor = at;
                }
            }
            KeyCode::ArrowRight | KeyCode::Delete => {
                if let Some(c) = self.text[self.cursor..].chars().next() {
                    let end = self.cursor + c.len_utf8();
                    if key == KeyCode::Delete {
                        self.text.replace_range(self.cursor..end, "");
                    } else {
                        self.cursor = end;
                    }
                }
            }
            _ => {
                if let Some(text) = text {
                    self.insert(text);
                }
            }
        }
    }
    fn finish(&mut self, outcome: Outcome) {
        if outcome == Outcome::Cancel {
            self.text.clone_from(&self.original);
            self.cursor = self.text.len();
        }
        self.outcome = Some(outcome);
        self.fallback = false;
        self.steam_open = false;
    }
}
fn boundary(text: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

#[derive(Resource, Default)]
pub(crate) struct TextEntry {
    session: Session,
    next_id: u64,
    callback: Option<bevy_steamworks::CallbackHandle>,
    results: KeyboardResults,
}
type KeyboardResults = Arc<Mutex<Vec<(u64, Option<String>)>>>;
impl TextEntry {
    /// Only the owning field can receive edits or a completion. Generation tags
    /// make a dismissed keyboard from a previous screen unable to submit here.
    pub fn apply(&mut self, target: Target, text: &mut String) -> Option<(usize, Option<Outcome>)> {
        if self.session.target != Some(target) {
            return None;
        }
        if *text != self.session.text {
            text.clone_from(&self.session.text);
        }
        Some((self.session.cursor, self.session.outcome.take()))
    }
    fn accept_result(&mut self, id: u64, text: Option<String>) {
        if self.session.id != id || self.session.target.is_none() || !self.session.steam_open {
            return;
        }
        if let Some(text) = text {
            self.session.text.clear();
            self.session.cursor = 0;
            self.session.insert(&text);
            self.session.finish(Outcome::Submit);
        } else {
            self.session.finish(Outcome::Cancel);
        }
        self.callback = None;
    }
}

pub(super) struct TextEntryPlugin;
impl Plugin for TextEntryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TextEntry>()
            .add_systems(PreUpdate, select_and_edit.in_set(InputSet::TextFocus))
            .add_systems(PreUpdate, controller_text.in_set(InputSet::TextActions))
            .add_systems(Update, (keyboard_clicks, draw_keyboard).chain());
    }
}

#[allow(clippy::too_many_arguments)]
fn select_and_edit(
    mut editor: ResMut<TextEntry>,
    mut active: ResMut<TextInputActive>,
    mut events: MessageReader<KeyboardInput>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    labels: Option<Res<crate::labels::LabelDraft>>,
    packaging: Option<Res<crate::ui::mixing::PackagingDraft>>,
    book: Option<Res<crate::textbook::TextbookView>>,
    rename: Option<Res<crate::menu::PendingRename>>,
    new_career: Option<Res<crate::menu::PendingNewCareer>>,
    menu_screen: Option<Res<State<crate::menu::MenuScreen>>>,
    paused: Res<Paused>,
    pause_screen: Option<Res<crate::settings::PauseScreen>>,
) {
    let selected = if menu_screen
        .as_ref()
        .is_some_and(|screen| **screen == crate::menu::MenuScreen::NameCareer)
    {
        new_career
            .as_ref()
            .filter(|career| career.back.is_some())
            .map(|career| (Target::NewCareerName, career.draft.clone(), 64))
    } else if menu_screen
        .as_ref()
        .is_some_and(|screen| **screen == crate::menu::MenuScreen::Save)
    {
        rename
            .as_ref()
            .filter(|rename| rename.source.is_some())
            .map(|rename| (Target::SaveName, rename.draft.clone(), 64))
    } else if paused.0
        && pause_screen
            .as_ref()
            .is_some_and(|s| **s == crate::settings::PauseScreen::Textbook)
    {
        book.as_ref()
            .filter(|b| b.searching)
            .map(|b| (Target::Search, b.query.clone(), 64))
    } else if !paused.0 {
        if let Some(InteractionMode::Labelling(entity)) = modes.iter().next() {
            labels.as_ref().map(|draft| {
                (
                    Target::Label(*entity),
                    draft.text.clone(),
                    crate::labels::MAX_LABEL,
                )
            })
        } else {
            packaging.as_ref().filter(|d| d.editing).and_then(|d| {
                d.machine.map(|e| {
                    (
                        Target::Packaging(e),
                        d.text.clone(),
                        crate::labels::MAX_LABEL,
                    )
                })
            })
        }
    } else {
        None
    };
    active.0 = selected.is_some();
    if selected.as_ref().map(|(target, _, _)| *target) != editor.session.target {
        editor.callback = None;
        editor.next_id = editor.next_id.wrapping_add(1);
        editor.session = Session {
            id: editor.next_id,
            ..default()
        };
        if let Some((target, text, limit)) = selected {
            editor.session.target = Some(target);
            editor.session.limit = limit;
            editor.session.insert(&text);
            editor.session.original = editor.session.text.clone();
        }
        // Opening a field with A/Enter must not also submit it.
        events.clear();
    }
    let results = editor
        .results
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default();
    for (id, text) in results {
        editor.accept_result(id, text);
    }
    editor.session.physical_edit = false;
    for event in events.read() {
        if active.0 && !editor.session.steam_open && event.state == ButtonState::Pressed {
            editor.session.physical_edit = true;
            editor.session.key(event.key_code, event.text.as_deref());
        }
    }
}

fn controller_text(
    mut editor: ResMut<TextEntry>,
    mut input: ResMut<LocalInputFrame>,
    client: Option<Res<bevy_steamworks::Client>>,
) {
    if editor.session.target.is_none() {
        return;
    }
    if editor.session.outcome.is_some() || editor.session.physical_edit {
        input.consume_all();
        return;
    }
    let reopen = input.take(Action::TextEntry);
    if input.controller != ControllerSource::None && (!editor.session.requested || reopen) {
        editor.session.requested = true;
        editor.session.steam_open = client
            .as_deref()
            .is_some_and(|client| open_steam_keyboard(&mut editor, client));
        editor.session.fallback = !editor.session.steam_open;
    }
    if !editor.session.fallback {
        if input.take(Action::Back) {
            editor.session.finish(Outcome::Cancel);
        } else if input.take(Action::Confirm) && !editor.session.steam_open {
            editor.session.finish(Outcome::Submit);
        }
        input.consume_all();
    } else if input.take(Action::Back) {
        editor.session.finish(Outcome::Cancel);
        input.consume_all();
    }
}

fn open_steam_keyboard(editor: &mut TextEntry, client: &bevy_steamworks::Client) -> bool {
    use steamworks_sys as sys;
    let id = editor.session.id;
    let results = editor.results.clone();
    editor.callback = Some(client.register_callback(
        move |event: bevy_steamworks::GamepadTextInputDismissed| {
            let result = event.submitted_text_len.and_then(|_| {
                // Steam is initialized while its callback runs. Allocate room for the
                // terminator and decode only through it; never trust a character count
                // as the byte length of a UTF-8 buffer.
                unsafe {
                    let utils = sys::SteamAPI_SteamUtils_v010();
                    if utils.is_null() {
                        return None;
                    }
                    let len = sys::SteamAPI_ISteamUtils_GetEnteredGamepadTextLength(utils) as usize;
                    if len > 16_384 {
                        return None;
                    }
                    let mut bytes = vec![0; len + 1];
                    if !sys::SteamAPI_ISteamUtils_GetEnteredGamepadTextInput(
                        utils,
                        bytes.as_mut_ptr().cast(),
                        bytes.len() as u32,
                    ) {
                        return None;
                    }
                    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                    String::from_utf8(bytes[..end].to_vec()).ok()
                }
            });
            if let Ok(mut queue) = results.lock() {
                queue.push((id, result));
            }
        },
    ));
    let description = std::ffi::CString::new("Enter text for ChemGame").unwrap();
    let existing = std::ffi::CString::new(editor.session.text.as_str()).unwrap();
    let success = unsafe {
        let utils = sys::SteamAPI_SteamUtils_v010();
        !utils.is_null()
            && sys::SteamAPI_ISteamUtils_ShowGamepadTextInput(
                utils,
                sys::EGamepadTextInputMode::k_EGamepadTextInputModeNormal,
                sys::EGamepadTextInputLineMode::k_EGamepadTextInputLineModeSingleLine,
                description.as_ptr(),
                editor.session.limit as u32,
                existing.as_ptr(),
            )
    };
    if !success {
        editor.callback = None;
    }
    success
}

#[derive(Component)]
struct KeyboardRoot;
#[derive(Component)]
struct KeyboardText;
#[derive(Component, Clone, Copy)]
enum KeyboardKey {
    Character(char),
    Shift,
    Backspace,
    Left,
    Right,
    Submit,
    Cancel,
}

fn keyboard_clicks(
    buttons: Query<(&Interaction, &KeyboardKey), Changed<Interaction>>,
    mut editor: ResMut<TextEntry>,
) {
    if !editor.session.fallback {
        return;
    }
    for (interaction, key) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match *key {
            KeyboardKey::Character(c) => {
                let c = if editor.session.shifted {
                    c.to_ascii_uppercase()
                } else {
                    c
                };
                editor.session.insert(&c.to_string());
            }
            KeyboardKey::Shift => editor.session.shifted = !editor.session.shifted,
            KeyboardKey::Backspace => editor.session.key(KeyCode::Backspace, None),
            KeyboardKey::Left => editor.session.key(KeyCode::ArrowLeft, None),
            KeyboardKey::Right => editor.session.key(KeyCode::ArrowRight, None),
            KeyboardKey::Submit => editor.session.finish(Outcome::Submit),
            KeyboardKey::Cancel => editor.session.finish(Outcome::Cancel),
        }
    }
}

fn draw_keyboard(
    mut commands: Commands,
    editor: Res<TextEntry>,
    roots: Query<Entity, With<KeyboardRoot>>,
    mut texts: Query<&mut Text, With<KeyboardText>>,
) {
    if !editor.session.fallback {
        for root in &roots {
            commands.entity(root).try_despawn();
        }
        return;
    }
    let caption = format!(
        "{}|{}\nA: select key   B: cancel   Shift: {}",
        &editor.session.text[..editor.session.cursor],
        &editor.session.text[editor.session.cursor..],
        if editor.session.shifted { "on" } else { "off" }
    );
    for mut text in &mut texts {
        text.0.clone_from(&caption);
    }
    if !roots.is_empty() {
        return;
    }
    commands
        .spawn((
            KeyboardRoot,
            crate::menu::NavigationScope(1000),
            GlobalZIndex(1000),
            Node {
                position_type: PositionType::Absolute,
                left: percent(5),
                bottom: px(38),
                width: percent(90),
                max_height: percent(88),
                overflow: Overflow::scroll_y(),
                padding: UiRect::all(px(12)),
                row_gap: px(4),
                flex_direction: FlexDirection::Column,
                ..default()
            },
            crate::ui::ScrollPane,
            ScrollPosition::default(),
            BackgroundColor(crate::ui::PANEL_BG),
        ))
        .with_children(|root| {
            root.spawn((
                crate::ui::label(caption, 16.0, crate::ui::TEXT),
                KeyboardText,
            ));
            for row in ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm", ".:-_/"] {
                root.spawn(Node {
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(2),
                    ..default()
                })
                .with_children(|line| {
                    for c in row.chars() {
                        line.spawn(crate::ui::button(c.to_string(), KeyboardKey::Character(c)));
                    }
                });
            }
            root.spawn(Node {
                flex_wrap: FlexWrap::Wrap,
                ..default()
            })
            .with_children(|line| {
                for (text, key) in [
                    ("Shift", KeyboardKey::Shift),
                    ("Space", KeyboardKey::Character(' ')),
                    ("Left", KeyboardKey::Left),
                    ("Right", KeyboardKey::Right),
                    ("Delete", KeyboardKey::Backspace),
                    ("Done", KeyboardKey::Submit),
                    ("Cancel", KeyboardKey::Cancel),
                ] {
                    line.spawn(crate::ui::button(text, key));
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_cursor_delete_and_limits_are_shared() {
        let mut session = Session {
            target: Some(Target::Search),
            limit: 4,
            ..default()
        };
        session.insert("aé🧪zignored");
        assert_eq!(session.text, "aé🧪z");
        session.key(KeyCode::ArrowLeft, None);
        session.key(KeyCode::Backspace, None);
        assert_eq!(session.text, "aéz");
        session.cursor = 2; // even a stale byte cursor cannot slice inside é
        session.key(KeyCode::Delete, None);
        assert_eq!(session.text, "az");
        // Control characters are the only thing every field filters out; a
        // newline pasted into a search box must not become part of the query.
        let mut pasted = Session {
            target: Some(Target::Search),
            limit: 64,
            ..default()
        };
        pasted.insert("host.local:5327 /é\n");
        assert_eq!(pasted.text, "host.local:5327 /é");
    }
    #[test]
    fn stale_keyboard_callback_cannot_submit_a_new_field() {
        let mut editor = TextEntry {
            session: Session {
                id: 2,
                target: Some(Target::Search),
                limit: 64,
                steam_open: true,
                ..default()
            },
            ..default()
        };
        editor.accept_result(1, Some("stale-query".into()));
        assert!(editor.session.text.is_empty());
        assert_eq!(editor.session.outcome, None);
        editor.accept_result(2, Some("real-query".into()));
        assert_eq!(editor.session.text, "real-query");
        assert_eq!(editor.session.outcome, Some(Outcome::Submit));
    }
}
