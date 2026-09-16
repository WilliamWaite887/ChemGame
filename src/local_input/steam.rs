use super::*;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Resource, Default)]
pub(super) struct SteamInputBackend {
    client: Option<bevy_steamworks::Client>,
    attempted: bool,
    active: u64,
    overlay: Arc<AtomicBool>,
    callback: Option<bevy_steamworks::CallbackHandle>,
    /// Origin-provided paths are consumed only by the dedicated glyph loader.
    pub glyphs: BTreeMap<Action, (String, String)>,
}
impl Drop for SteamInputBackend {
    fn drop(&mut self) {
        if let Some(client) = &self.client {
            client.input().shutdown();
        }
    }
}
impl SteamInputBackend {
    pub fn overlay_active(&self) -> bool {
        self.overlay.load(Ordering::Relaxed)
    }
    pub fn poll(
        &mut self,
        available: Option<&bevy_steamworks::Client>,
        context: Context,
    ) -> ControllerFrame {
        if !self.attempted {
            self.attempted = true;
            if let Some(client) = available {
                let input = client.input();
                if input.init(true) {
                    let path = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|p| p.join("steam-input/actions.vdf")))
                        .filter(|p| p.is_file())
                        .or_else(|| {
                            #[cfg(not(feature = "packed-assets"))]
                            {
                                Some(
                                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                                        .join("release/steam-input/actions.vdf"),
                                )
                            }
                            #[cfg(feature = "packed-assets")]
                            {
                                None
                            }
                        });
                    if let Some(path) = path {
                        if !input.set_input_action_manifest_file_path(&path.to_string_lossy()) {
                            warn!("Steam Input did not accept the action manifest");
                        }
                    }
                    let overlay = self.overlay.clone();
                    self.callback = Some(client.register_callback(
                        move |event: bevy_steamworks::GameOverlayActivated| {
                            overlay.store(event.active, Ordering::Relaxed);
                        },
                    ));
                    self.client = Some(client.clone());
                } else {
                    warn!("Steam Input initialization failed; using ordinary gamepad input");
                }
            }
        }
        let Some(client) = &self.client else {
            return default();
        };
        let input = client.input();
        // Steam callbacks run in First. Explicit polling happens here, after
        // Bevy input and test injection, directly before sampling actions.
        input.run_frame();
        let mut handles = [0u64; steamworks_sys::STEAM_INPUT_MAX_COUNT as usize];
        let count = input
            .get_connected_controllers_slice(&mut handles)
            .min(handles.len());
        let valid = &handles[..count];
        if self.active == 0 || !valid.contains(&self.active) {
            self.active = valid.iter().copied().find(|h| *h != 0).unwrap_or(0);
        }
        if self.active == 0 {
            self.glyphs.clear();
            return default();
        }
        let action_set = input.get_action_set_handle(if context == Context::Roaming {
            "Gameplay"
        } else {
            "Panels"
        });
        if action_set == 0 {
            return default();
        }
        input.activate_action_set_handle(self.active, action_set);
        let mut frame = ControllerFrame {
            source: ControllerSource::Steam(self.active),
            ..default()
        };
        for action in Action::ALL {
            let handle = input.get_digital_action_handle(action.name());
            if handle == 0 {
                continue;
            }
            let data = input.get_digital_action_data(self.active, handle);
            if data.bActive && data.bState {
                frame.held |= action.bit();
            }
            let mut origins = input.get_digital_action_origins(self.active, action_set, handle);
            // Instructions shown inside a panel also describe roaming actions.
            // Query those bindings without activating the gameplay action set.
            if origins.is_empty() {
                let gameplay = input.get_action_set_handle("Gameplay");
                if gameplay != 0 && gameplay != action_set {
                    origins = input.get_digital_action_origins(self.active, gameplay, handle);
                }
            }
            if let Some(origin) = origins.first() {
                self.glyphs.insert(
                    action,
                    (
                        input.get_glyph_for_action_origin(*origin),
                        input.get_string_for_action_origin(*origin),
                    ),
                );
            } else {
                self.glyphs.remove(&action);
            }
        }
        for (name, target) in [("move", &mut frame.left), ("panel_look", &mut frame.right)] {
            let handle = input.get_analog_action_handle(name);
            if handle != 0 {
                let data = input.get_analog_action_data(self.active, handle);
                if data.bActive {
                    let value = Vec2::new(data.x, -data.y);
                    if value.is_finite() {
                        *target = value.clamp_length_max(1.0);
                    }
                }
            }
        }
        let handle = input.get_analog_action_handle("look");
        if handle != 0 {
            let data = input.get_analog_action_data(self.active, handle);
            let value = Vec2::new(data.x, data.y);
            if data.bActive && value.is_finite() {
                frame.look_delta = value;
            }
        }
        frame
    }
    pub fn open_binding_panel(&self) -> bool {
        self.active != 0
            && self
                .client
                .as_ref()
                .is_some_and(|c| c.input().show_binding_panel(self.active))
    }
}
