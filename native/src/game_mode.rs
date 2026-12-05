use std::sync::{mpsc::Sender, Arc, Mutex};

use eframe::egui;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::platform::Cmd;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Toggle,
    Next,
    Prev,
    VolumeUp,
    VolumeDown,
    CycleView,
}

pub const ACTIONS: [Shortcut; 6] = [
    Shortcut::Toggle,
    Shortcut::Next,
    Shortcut::Prev,
    Shortcut::VolumeUp,
    Shortcut::VolumeDown,
    Shortcut::CycleView,
];

impl Shortcut {
    pub fn label(self) -> &'static str {
        match self {
            Self::Toggle => "hkPlay",
            Self::Next => "hkNext",
            Self::Prev => "hkPrev",
            Self::VolumeUp => "gameVolUp",
            Self::VolumeDown => "gameVolDown",
            Self::CycleView => "gameCycleView",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameView {
    #[default]
    Window,
    Island,
    Tray,
}

impl GameView {
    pub fn initial() -> Self {
        if std::env::args_os().any(|arg| arg == "--tray") { Self::Tray } else { Self::Window }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Window => Self::Island,
            Self::Island => Self::Tray,
            Self::Tray => Self::Window,
        }
    }

    pub fn hides_window(self) -> bool {
        self != Self::Window
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IslandMode {
    Off,
    #[default]
    Brief,
    Pinned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Corner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Monitor {
    #[default]
    Foreground,
    Primary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandPrefs {
    pub mode: IslandMode,
    pub corner: Corner,
    pub monitor: Monitor,
    pub opacity: u8,
}

impl Default for IslandPrefs {
    fn default() -> Self {
        Self {
            mode: IslandMode::Brief,
            corner: Corner::TopRight,
            monitor: Monitor::Foreground,
            opacity: 85,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GamePrefs {
    pub island: IslandPrefs,
    #[serde(deserialize_with = "load_bindings")]
    pub bindings: [String; ACTIONS.len()],
}

impl Default for GamePrefs {
    fn default() -> Self {
        Self {
            island: IslandPrefs::default(),
            bindings: [
                "Ctrl+Alt+Space",
                "Ctrl+Alt+Right",
                "Ctrl+Alt+Left",
                "Ctrl+Alt+Up",
                "Ctrl+Alt+Down",
                "Ctrl+Alt+I",
            ].map(str::to_owned),
        }
    }
}

fn load_bindings<'de, D>(deserializer: D) -> Result<[String; ACTIONS.len()], D::Error>
where
    D: Deserializer<'de>,
{
    let stored = Vec::<String>::deserialize(deserializer)?;
    let legacy = stored.len() == 7;
    let defaults = GamePrefs::default().bindings;
    let mut bindings = defaults.clone();
    for (binding, text) in bindings.iter_mut().zip(stored) {
        *binding = text;
    }
    if legacy {
        for (index, old_default) in [(3, "Ctrl+Alt+PageUp"), (4, "Ctrl+Alt+PageDown"), (5, "Ctrl+Alt+F9")] {
            let new_default = parse_binding(&defaults[index]).ok().flatten();
            let occupied = bindings.iter().enumerate().any(|(i, binding)| {
                i != index && parse_binding(binding).ok().flatten() == new_default
            });
            if bindings[index] == old_default && !occupied {
                bindings[index].clone_from(&defaults[index]);
            }
        }
    }
    Ok(bindings)
}

#[derive(Debug)]
pub enum BindingError {
    Format,
    Duplicate,
    Occupied,
    Unavailable,
    Windows(String),
}

impl BindingError {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Format => "gameBindFormat",
            Self::Duplicate => "gameBindDuplicate",
            Self::Occupied => "gameBindOccupied",
            Self::Unavailable => "gameBindUnavailable",
            Self::Windows(_) => "gameBindWindows",
        }
    }

    pub fn message(&self, en: bool) -> String {
        let label = crate::i18n::tr(self.label(), en);
        match self {
            Self::Windows(reason) => format!("{label} ({reason})"),
            _ => label.to_owned(),
        }
    }
}

impl From<global_hotkey::Error> for BindingError {
    fn from(error: global_hotkey::Error) -> Self {
        match error {
            global_hotkey::Error::AlreadyRegistered(_) => Self::Occupied,
            other => Self::Windows(other.to_string()),
        }
    }
}

fn parse_binding(value: &str) -> Result<Option<HotKey>, BindingError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let key: HotKey = value.parse().map_err(|_| BindingError::Format)?;
    if !key.mods.intersects(Modifiers::CONTROL | Modifiers::ALT)
        || key.mods.contains(Modifiers::META)
        || key.key == Code::F12
    {
        return Err(BindingError::Format);
    }
    Ok(Some(key))
}

pub struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    registered: Arc<Mutex<[Option<HotKey>; ACTIONS.len()]>>,
    pub errors: [Option<BindingError>; ACTIONS.len()],
}

impl Hotkeys {
    pub fn new(tx: Sender<Cmd>, ctx: egui::Context, prefs: &GamePrefs) -> Self {
        let registered = Arc::new(Mutex::new([None; ACTIONS.len()]));
        let mut hotkeys = Self {
            manager: GlobalHotKeyManager::new().ok(),
            registered: Arc::clone(&registered),
            errors: Default::default(),
        };
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state != HotKeyState::Pressed {
                return;
            }
            let action = ACTIONS.into_iter().zip(*registered.lock().unwrap())
                .find_map(|(action, key)| key.filter(|key| key.id() == event.id).map(|_| action));
            if let Some(action) = action {
                let _ = tx.send(Cmd::Shortcut(action));
                ctx.request_repaint();
            }
        }));
        for action in ACTIONS {
            let index = action as usize;
            hotkeys.errors[index] = hotkeys.replace(action, &prefs.bindings[index]).err();
        }
        hotkeys
    }

    pub fn is_registered(&self, action: Shortcut) -> bool {
        self.registered.lock().unwrap()[action as usize].is_some()
    }

    pub fn replace(&mut self, action: Shortcut, value: &str) -> Result<(), BindingError> {
        let replacement = parse_binding(value)?;
        let index = action as usize;
        let old = self.registered.lock().unwrap()[index];
        if old != replacement {
            let manager = self.manager.as_ref().ok_or(BindingError::Unavailable)?;
            if let Some(key) = replacement {
                if self.registered.lock().unwrap().iter().any(|entry| *entry == Some(key)) {
                    return Err(BindingError::Duplicate);
                }
                manager.register(key)?;
            }
            if let Some(key) = old {
                if let Err(error) = manager.unregister(key) {
                    if let Some(key) = replacement {
                        let _ = manager.unregister(key);
                    }
                    return Err(error.into());
                }
            }
            self.registered.lock().unwrap()[index] = replacement;
        }
        self.errors[index] = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "game_mode_tests.rs"]
mod tests;
