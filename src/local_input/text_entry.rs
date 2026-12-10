//! Text fields share Unicode editing, Steam OSK lifetime and a fallback keyboard.
use super::*;
use bevy::input::{keyboard::KeyboardInput, ButtonState};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Label(Entity),
    Packaging(Entity),
    /// A typed dispense amount at the ChemMaster 5000.
    Amount(Entity),
    BenchNumber(Entity, u8),
    /// How many empties a packager restock orders: whole numbers only.
    Restock(Entity),
    SaveName,
    NewCareerName,
    NotebookSearch,
    ManualSearch,
    MasterySearch(Entity),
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
        // An amount takes a character at a time, each only if the result is
        // still an amount - so a third decimal or second point never lands.
        if self.numeric() {
            for c in text.chars() {
                if self.text.chars().count() >= self.limit {
                    break;
                }
                let mut next = self.text.clone();
                next.insert(self.cursor, c);
                if self.target.is_some_and(|target| accepts(target, &next)) {
                    self.text = next;
                    self.cursor += c.len_utf8();
                }
            }
            return;
        }
        let room = self.limit.saturating_sub(self.text.chars().count());
        // Control characters only: every remaining field is free text.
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
            KeyCode::Tab
                if matches!(
                    self.target,
                    Some(Target::ManualSearch | Target::NotebookSearch | Target::MasterySearch(_))
                ) =>
            {
                self.finish(Outcome::Submit);
            }
            KeyCode::Tab
                if matches!(
                    self.target,
                    Some(
                        Target::Packaging(_)
                            | Target::Amount(_)
                            | Target::BenchNumber(..)
                            | Target::Restock(_)
                    )
                ) =>
            {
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
    /// Amount fields get the numpad, for every input device: a controller
    /// has no keys, and a mouse can click it as easily as type.
    fn numeric(&self) -> bool {
        matches!(
            self.target,
            Some(Target::Amount(_) | Target::BenchNumber(..) | Target::Restock(_))
        )
    }
    /// A count, not an amount: the numpad has no point key.
    fn whole(&self) -> bool {
        matches!(self.target, Some(Target::Restock(_)))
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
/// Digits with at most one point and at most two digits after it - the
/// hundredths a `Units` holds. Partial input like `3.` is fine.
pub(crate) fn amount_shape(text: &str) -> bool {
    let (whole, decimals) = text.split_once('.').unwrap_or((text, ""));
    whole.chars().all(|c| c.is_ascii_digit())
        && decimals.len() <= 2
        && decimals.chars().all(|c| c.is_ascii_digit())
}
/// What a numeric field may hold: an amount, or digits alone for a count.
pub(crate) fn accepts(target: Target, text: &str) -> bool {
    match target {
        Target::Restock(_) => text.chars().all(|c| c.is_ascii_digit()),
        _ => amount_shape(text),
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
    packaging: Option<Res<crate::ui::packager::PackagingDraft>>,
    amount: Option<Res<crate::ui::packager::AmountDraft>>,
    bench: Option<Res<crate::bench::ui::BenchNumberDraft>>,
    notebook: Option<Res<crate::ui::BookView>>,
    rename: Option<Res<crate::menu::PendingRename>>,
    new_career: Option<Res<crate::menu::PendingNewCareer>>,
    menu_screen: Option<Res<State<crate::menu::MenuScreen>>>,
    paused: Res<Paused>,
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
    } else if !paused.0 {
        if let Some(InteractionMode::Labelling(entity)) = modes.iter().next() {
            labels.as_ref().map(|draft| {
                (
                    Target::Label(*entity),
                    draft.text.clone(),
                    crate::labels::MAX_LABEL,
                )
            })
        } else if let Some((target, text)) = notebook
            .as_deref()
            .and_then(crate::ui::BookView::recipe_search)
            .filter(|(target, _)| match *target {
                Target::MasterySearch(machine) => modes
                    .iter()
                    .any(|mode| *mode == InteractionMode::UsingMachine(machine)),
                _ => true,
            })
        {
            Some((target, text.into(), 64))
        } else {
            bench
                .as_ref()
                .filter(|d| d.editing)
                .and_then(|d| {
                    d.bench
                        .map(|e| (Target::BenchNumber(e, d.field), d.text.clone(), 8))
                })
                .or_else(|| {
                    packaging.as_ref().filter(|d| d.editing).and_then(|d| {
                        d.machine.map(|e| {
                            (
                                Target::Packaging(e),
                                d.text.clone(),
                                crate::labels::MAX_LABEL,
                            )
                        })
                    })
                })
                .or_else(|| {
                    amount
                        .as_ref()
                        .filter(|d| d.editing)
                        .and_then(|d| d.machine.map(|e| (Target::Amount(e), d.text.clone(), 8)))
                })
                .or_else(|| {
                    let draft = packaging.as_ref()?;
                    let count = draft.restock.as_ref().filter(|r| r.editing)?;
                    draft.machine.map(|e| {
                        (
                            Target::Restock(e),
                            count.text.clone(),
                            crate::machines::packaging::MAX_CARTON_DIGITS,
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
            // Up at once, and never Steam's keyboard, which is for words.
            editor.session.fallback = editor.session.numeric();
            editor.session.requested = editor.session.numeric();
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
    let reopen = input.take(Action::TextEntry) && !editor.session.numeric();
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

/// Whether the drawn keyboard is the numpad, and a whole-number one, so
/// switching straight to a different kind of field redraws it.
#[derive(Component)]
pub(crate) struct KeyboardRoot(bool, bool);
#[derive(Component)]
struct KeyboardText;
#[derive(Component, Clone, Copy)]
pub(crate) enum KeyboardKey {
    Character(char),
    Shift,
    Backspace,
    Left,
    Right,
    Submit,
    Cancel,
    Clear,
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
            KeyboardKey::Clear => {
                editor.session.text.clear();
                editor.session.cursor = 0;
            }
        }
    }
}

fn draw_keyboard(
    mut commands: Commands,
    editor: Res<TextEntry>,
    roots: Query<(Entity, &KeyboardRoot)>,
    mut texts: Query<&mut Text, With<KeyboardText>>,
    machines: Query<&crate::machines::Machine>,
) {
    let numeric = editor.session.numeric();
    let whole = editor.session.whole();
    let mut drawn = false;
    for (root, kind) in &roots {
        if editor.session.fallback && kind.0 == numeric && kind.1 == whole {
            drawn = true;
        } else {
            commands.entity(root).try_despawn();
        }
    }
    if !editor.session.fallback {
        return;
    }
    let (before, after) = editor.session.text.split_at(editor.session.cursor);
    let caption = if whole {
        format!("{before}|{after}")
    } else if numeric {
        format!("{before}|{after} u")
    } else {
        format!(
            "{before}|{after}\nA: select key   B: cancel   Shift: {}",
            if editor.session.shifted { "on" } else { "off" }
        )
    };
    for mut text in &mut texts {
        text.0.clone_from(&caption);
    }
    if drawn {
        return;
    }
    if let Some(
        Target::Amount(machine) | Target::BenchNumber(machine, _) | Target::Restock(machine),
    ) = editor.session.target
    {
        let accent = machines.get(machine).map_or(crate::ui::BOOK_ACCENT, |m| {
            crate::ui::machine_accent(m.kind)
        });
        draw_numpad(&mut commands, caption, accent, whole);
        return;
    }
    commands
        .spawn((
            KeyboardRoot(false, false),
            crate::menu::NavigationScope(1000),
            GlobalZIndex(1000),
            // A `Node` passes clicks by default: one between the keys pressed
            // whatever panel button lay under it and dropped the edit.
            bevy::ui::FocusPolicy::Block,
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

/// A calculator-style pad for typing an amount, or a `whole` count, framed
/// like the machine panel it opened from: same chrome, accent, readout box
/// and button tones.
fn draw_numpad(commands: &mut Commands, caption: String, accent: Color, whole: bool) {
    use crate::ui::{
        label, styled_button, ButtonTone, LABEL_INK, PANEL_BG, SECTION_BG, TEXT, TEXT_DIM,
    };
    let key = |text: char| {
        (
            text.to_string(),
            KeyboardKey::Character(text),
            ButtonTone::Choice,
        )
    };
    let point = if whole {
        (
            ".".into(),
            KeyboardKey::Character('.'),
            ButtonTone::Disabled,
        )
    } else {
        key('.')
    };
    let rows = [
        [key('7'), key('8'), key('9')],
        [key('4'), key('5'), key('6')],
        [key('1'), key('2'), key('3')],
        [
            point,
            key('0'),
            ("Del".into(), KeyboardKey::Backspace, ButtonTone::Utility),
        ],
        [
            ("Cancel".into(), KeyboardKey::Cancel, ButtonTone::Utility),
            ("Clear".into(), KeyboardKey::Clear, ButtonTone::Utility),
            ("Done".into(), KeyboardKey::Submit, ButtonTone::Primary),
        ],
    ];
    commands
        .spawn((
            KeyboardRoot(true, whole),
            crate::menu::NavigationScope(1000),
            GlobalZIndex(1000),
            bevy::ui::FocusPolicy::Block,
            Node {
                position_type: PositionType::Absolute,
                left: percent(50),
                top: percent(50),
                margin: UiRect::new(px(-142), px(0), px(-215), px(0)),
                width: px(284),
                padding: UiRect::all(px(16)),
                row_gap: px(8),
                flex_direction: FlexDirection::Column,
                border: UiRect::all(px(2)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(PANEL_BG),
            crate::ui::shell_chrome(accent),
        ))
        .with_children(|pad| {
            pad.spawn(label(
                if whole { "COUNT" } else { "AMOUNT" },
                13.0,
                accent.mix(&TEXT, 0.25),
            ));
            pad.spawn(crate::ui::accent_rule(accent));
            pad.spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(12), px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    justify_content: JustifyContent::FlexEnd,
                    ..default()
                },
                BackgroundColor(SECTION_BG),
                BorderColor::all(LABEL_INK),
            ))
            .with_children(|readout| {
                readout.spawn((label(caption, 24.0, LABEL_INK), KeyboardText));
            });
            for row in rows {
                pad.spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::SpaceBetween,
                    ..default()
                })
                .with_children(|line| {
                    for (text, key, tone) in row {
                        line.spawn(styled_button(text, key, tone)).insert(Node {
                            width: px(76),
                            height: px(42),
                            margin: UiRect::all(px(2)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect {
                                left: px(1),
                                right: px(1),
                                top: px(1),
                                bottom: px(2),
                            },
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        });
                    }
                });
            }
            pad.spawn(label(
                format!(
                    "{}  Type or press keys - Enter / A to confirm, Esc / B to cancel.",
                    if whole {
                        format!(
                            "Whole numbers, up to {}.",
                            crate::machines::packaging::MAX_CARTON
                        )
                    } else {
                        "Exact to 0.01u.".into()
                    }
                ),
                12.0,
                TEXT_DIM,
            ));
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_cursor_delete_and_limits_are_shared() {
        let mut session = Session {
            target: Some(Target::SaveName),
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
        // newline pasted into a name field must not become part of the name.
        let mut pasted = Session {
            target: Some(Target::SaveName),
            limit: 64,
            ..default()
        };
        pasted.insert("host.local:5327 /é\n");
        assert_eq!(pasted.text, "host.local:5327 /é");
    }
    #[test]
    fn amount_fields_take_only_digits_and_a_point() {
        let mut session = Session {
            target: Some(Target::Amount(Entity::PLACEHOLDER)),
            limit: 8,
            ..default()
        };
        session.insert("1a2.-5u");
        assert_eq!(session.text, "12.5");
        session.insert("6.79");
        assert_eq!(
            session.text, "12.56",
            "a third decimal or second point never lands"
        );
        let mut count = Session {
            target: Some(Target::Restock(Entity::PLACEHOLDER)),
            limit: 2,
            ..default()
        };
        count.insert("1.5x23");
        assert_eq!(count.text, "15", "a count takes digits only, to its limit");
    }

    #[test]
    fn stale_keyboard_callback_cannot_submit_a_new_field() {
        let mut editor = TextEntry {
            session: Session {
                id: 2,
                target: Some(Target::SaveName),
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
