use super::*;

#[test]
fn accepts_ctrl_alt_and_rejects_plain_game_controls() {
    assert!(parse_binding("Ctrl+Alt+Right").unwrap().is_some());
    assert!(parse_binding("Ctrl+Shift+F8").unwrap().is_some());
    assert!(parse_binding("  ").unwrap().is_none());
    assert!(parse_binding("W").is_err());
    assert!(parse_binding("Shift+W").is_err());
    assert!(parse_binding("Alt+F12").is_err());
}

#[test]
fn defaults_are_distinct_and_preserve_existing_playback_bindings() {
    let prefs = GamePrefs::default();
    let mut ids = std::collections::HashSet::new();
    for action in ACTIONS {
        let binding = parse_binding(&prefs.bindings[action as usize]).unwrap().unwrap();
        assert!(ids.insert(binding.id()));
    }
    assert_eq!(prefs.bindings[Shortcut::Toggle as usize], "Ctrl+Alt+Space");
    assert_eq!(prefs.bindings[Shortcut::Next as usize], "Ctrl+Alt+Right");
    assert_eq!(prefs.bindings[Shortcut::Prev as usize], "Ctrl+Alt+Left");
    assert_eq!(prefs.bindings[Shortcut::CycleView as usize], "Ctrl+Alt+I");
    assert_eq!(prefs.bindings[Shortcut::VolumeUp as usize], "Ctrl+Alt+Up");
}

#[test]
fn one_shortcut_cycles_from_the_window_to_the_island_to_the_tray() {
    let island = GameView::Window.next();
    assert_eq!(island, GameView::Island);
    assert!(island.hides_window());
    let tray = island.next();
    assert_eq!(tray, GameView::Tray);
    assert!(tray.hides_window());
    assert_eq!(tray.next(), GameView::Window);
    assert!(!tray.next().hides_window());
}

#[test]
fn legacy_shortcuts_migrate_defaults_and_keep_custom_bindings() {
    let prefs: GamePrefs = serde_json::from_str(r#"{
        "bindings":["Ctrl+Shift+P","Ctrl+Alt+Right","Ctrl+Alt+Left",
                    "Ctrl+Alt+PageUp","Ctrl+Alt+PageDown","Ctrl+Alt+F9","Ctrl+Alt+F10"]
    }"#).unwrap();
    assert_eq!(prefs.bindings[Shortcut::Toggle as usize], "Ctrl+Shift+P");
    assert_eq!(prefs.bindings[Shortcut::VolumeUp as usize], "Ctrl+Alt+Up");
    assert_eq!(prefs.bindings[Shortcut::VolumeDown as usize], "Ctrl+Alt+Down");
    assert_eq!(prefs.bindings[Shortcut::CycleView as usize], "Ctrl+Alt+I");

    let prefs: GamePrefs = serde_json::from_str(r#"{
        "bindings":["Ctrl+Alt+I","Ctrl+Alt+Right","Ctrl+Alt+Left",
                    "Ctrl+Shift+Up","Ctrl+Alt+PageDown","Ctrl+Alt+F9","Ctrl+Alt+F10"]
    }"#).unwrap();
    assert_eq!(prefs.bindings[Shortcut::CycleView as usize], "Ctrl+Alt+F9");
    assert_eq!(prefs.bindings[Shortcut::VolumeUp as usize], "Ctrl+Shift+Up");
}

#[test]
fn occupied_windows_shortcut_preserves_previous_binding() {
    let contender = GlobalHotKeyManager::new().unwrap();
    let occupied = parse_binding("Ctrl+Alt+Shift+F14").unwrap().unwrap();
    contender.register(occupied).unwrap();
    let mut hotkeys = Hotkeys {
        manager: Some(GlobalHotKeyManager::new().unwrap()),
        registered: Arc::new(Mutex::new([None; ACTIONS.len()])),
        errors: Default::default(),
    };

    let original = "Ctrl+Alt+Shift+F13";
    hotkeys.replace(Shortcut::Next, original).unwrap();
    assert!(matches!(
        hotkeys.replace(Shortcut::Prev, original),
        Err(BindingError::Duplicate),
    ));
    assert!(matches!(
        hotkeys.replace(Shortcut::Next, "Ctrl+Alt+Shift+F14"),
        Err(BindingError::Occupied),
    ));
    assert!(contender.register(parse_binding(original).unwrap().unwrap()).is_err());
}
