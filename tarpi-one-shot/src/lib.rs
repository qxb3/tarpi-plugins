//! `/one-shot`: permanently lock a chat against editing, undo, regenerate,
//! continue, swipes, greeting changes and summary branches.
//!
//! The lock and armed confirmation state belong to this plugin. The host only
//! exposes generic hooks, commands, a status tag layer and plugin settings.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use tarpi_plugin::*;

const SETTINGS_KEY: &str = "locked_chats";
const TAG: &str = "one-shot \u{b7} read-only";

/// The chat commands refused while a chat is locked.
fn blocked_command(command: &str) -> Option<&'static str> {
    match command {
        "undo" | "u" => Some("undo"),
        "regen" => Some("regenerate"),
        "swipe" => Some("swipes"),
        "continue" | "c" => Some("continue"),
        "deletebranch" | "db" => Some("branching"),
        "summarize" | "summ" => Some("branching (summarize)"),
        "new-greeting" | "ng" => Some("adding greetings"),
        "del-greeting" | "dg" => Some("greetings"),
        _ => None,
    }
}

fn blocked_operation(operation: &str) -> Option<&'static str> {
    match operation {
        "message.edit" | "message.update" => Some("editing"),
        "message.delete" => Some("deleting messages"),
        "message.undo" => Some("undo"),
        "message.swipe_next" | "message.swipe_prev" | "message.swipe_add"
        | "message.swipe_delete" => Some("swipes"),
        "message.branch" => Some("branching"),
        "chat.summary" => Some("branching (summarize)"),
        "greeting.add" | "greeting.select" | "greeting.delete" => Some("greetings"),
        "generation.regenerate" => Some("regenerate"),
        "generation.swipe" => Some("swipes"),
        "generation.continue" => Some("continue"),
        _ => None,
    }
}

fn blocked_generation_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "regenerate" => Some("regenerate"),
        "swipe" => Some("swipes"),
        "continue" => Some("continue"),
        _ => None,
    }
}

fn chat_key(chat: &Value) -> Option<String> {
    let avatar = chat.get("avatar")?.as_str()?.trim();
    let file = chat.get("file")?.as_str()?.trim();
    if file.is_empty() {
        return None;
    }
    Some(format!("{avatar}/{file}"))
}

fn legacy_locked(chat: &Value) -> bool {
    chat.pointer("/header/chat_metadata/tarpi_one_shot")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn load_locked(value: Value) -> BTreeSet<String> {
    match value {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Value::Object(map) => map
            .into_iter()
            .filter(|(_, v)| v.as_bool().unwrap_or(true))
            .map(|(k, _)| k)
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn locked_value(locked: &BTreeSet<String>) -> Value {
    Value::Array(locked.iter().cloned().map(Value::String).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Chord {
    code: String,
    ch: Option<char>,
    ctrl: bool,
    alt: bool,
    shift: bool,
}

impl Chord {
    fn matches(&self, event: &InputEvent) -> bool {
        let InputEvent::Key {
            code,
            char,
            modifiers,
            kind,
        } = event
        else {
            return false;
        };
        if !kind.is_empty() && kind != "Press" && kind != "Repeat" {
            return false;
        }
        let mut event_ch = *char;
        let mut event_code = code.as_str();
        if event_code == "Char" {
            if let Some(c) = event_ch.as_mut() {
                if c.is_ascii_alphabetic() {
                    *c = c.to_ascii_lowercase();
                }
            }
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        for m in modifiers {
            match m.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => ctrl = true,
                "ALT" => alt = true,
                "SHIFT" => shift = true,
                _ => {}
            }
        }
        if event_code == "BackTab" {
            shift = false;
        }
        if event_code == "Char" {
            event_code = "Char";
        }
        self.code == event_code
            && self.ch == event_ch
            && self.ctrl == ctrl
            && self.alt == alt
            && self.shift == shift
    }
}

#[derive(Clone, Debug)]
struct Keymap {
    actions: BTreeMap<String, Vec<Chord>>,
}

impl Keymap {
    const ACTIONS: [&'static str; 9] = [
        "stop",
        "edit_last",
        "edit_user",
        "regenerate",
        "continue",
        "swipe_prev",
        "swipe_next",
        "branch_prev",
        "branch_next",
    ];

    fn defaults() -> Self {
        let mut actions = BTreeMap::new();
        for (name, keys) in [
            ("stop", vec!["esc"]),
            ("edit_last", vec!["ctrl+p"]),
            ("edit_user", vec!["ctrl+o"]),
            ("regenerate", vec!["ctrl+r"]),
            ("continue", vec!["ctrl+k"]),
            ("swipe_prev", vec!["left"]),
            ("swipe_next", vec!["right"]),
            ("branch_prev", vec!["ctrl+left"]),
            ("branch_next", vec!["ctrl+right"]),
        ] {
            actions.insert(
                name.to_string(),
                keys.into_iter()
                    .filter_map(parse_chord)
                    .collect::<Vec<_>>(),
            );
        }
        Self { actions }
    }

    fn load() -> Self {
        let mut keymap = Self::defaults();
        let Some(path) = config_path().map(|d| d.join("config.yaml")) else {
            return keymap;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return keymap;
        };
        let Ok(yaml) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
            return keymap;
        };
        let Some(keybinds) = yaml
            .as_mapping()
            .and_then(|m| m.get(serde_yaml::Value::String("keybinds".into())))
            .and_then(serde_yaml::Value::as_mapping)
        else {
            return keymap;
        };
        for (key, value) in keybinds {
            let Some(name) = key.as_str() else {
                continue;
            };
            if !Self::ACTIONS.contains(&name) {
                continue;
            }
            let specs: Vec<String> = match value {
                serde_yaml::Value::String(s) => vec![s.clone()],
                serde_yaml::Value::Sequence(items) => items
                    .iter()
                    .filter_map(serde_yaml::Value::as_str)
                    .map(str::to_string)
                    .collect(),
                _ => continue,
            };
            let mut chords = Vec::new();
            let mut disabled = false;
            for spec in specs {
                let lower = spec.trim().to_ascii_lowercase();
                if matches!(lower.as_str(), "none" | "off" | "unbound" | "disabled") {
                    disabled = true;
                    break;
                }
                if let Some(chord) = parse_chord(&spec) {
                    chords.push(chord);
                }
            }
            if disabled {
                chords.clear();
            }
            keymap.actions.insert(name.to_string(), chords);
        }
        keymap
    }

    fn matches(&self, action: &str, event: &InputEvent) -> bool {
        self.actions
            .get(action)
            .is_some_and(|chords| chords.iter().any(|c| c.matches(event)))
    }
}

fn config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return Some(PathBuf::from(x).join("tarpi"));
        }
    }
    dirs::config_dir().map(|d| d.join("tarpi"))
}

fn parse_chord(raw: &str) -> Option<Chord> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let key_part = *parts.last()?;
    let mut chord = Chord {
        code: String::new(),
        ch: None,
        ctrl: false,
        alt: false,
        shift: false,
    };
    for part in &parts[..parts.len().saturating_sub(1)] {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => chord.ctrl = true,
            "alt" | "option" => chord.alt = true,
            "shift" => chord.shift = true,
            _ => return None,
        }
    }
    let lower = key_part.to_ascii_lowercase();
    match lower.as_str() {
        "enter" | "return" => chord.code = "Enter".into(),
        "esc" | "escape" => chord.code = "Esc".into(),
        "tab" => chord.code = "Tab".into(),
        "backtab" => {
            chord.code = "BackTab".into();
            chord.shift = false;
        }
        "up" | "arrowup" => chord.code = "Up".into(),
        "down" | "arrowdown" => chord.code = "Down".into(),
        "left" | "arrowleft" => chord.code = "Left".into(),
        "right" | "arrowright" => chord.code = "Right".into(),
        "home" => chord.code = "Home".into(),
        "end" => chord.code = "End".into(),
        "pageup" | "pgup" => chord.code = "PageUp".into(),
        "pagedown" | "pgdn" | "pagedn" => chord.code = "PageDown".into(),
        "backspace" | "bs" => chord.code = "Backspace".into(),
        "delete" | "del" => chord.code = "Delete".into(),
        "insert" | "ins" => chord.code = "Insert".into(),
        "space" => {
            chord.code = "Char".into();
            chord.ch = Some(' ');
        }
        "plus" => {
            chord.code = "Char".into();
            chord.ch = Some('+');
        }
        "minus" | "dash" => {
            chord.code = "Char".into();
            chord.ch = Some('-');
        }
        "comma" => {
            chord.code = "Char".into();
            chord.ch = Some(',');
        }
        "slash" => {
            chord.code = "Char".into();
            chord.ch = Some('/');
        }
        "colon" => {
            chord.code = "Char".into();
            chord.ch = Some(':');
        }
        "question" => {
            chord.code = "Char".into();
            chord.ch = Some('?');
        }
        _ => {
            if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                if (1..=24).contains(&n) {
                    chord.code = format!("F{n}");
                } else {
                    return None;
                }
            } else {
                let mut chars = key_part.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() && !c.is_whitespace() => {
                        chord.code = "Char".into();
                        chord.ch = Some(if c.is_ascii_alphabetic() {
                            c.to_ascii_lowercase()
                        } else {
                            c
                        });
                    }
                    _ => return None,
                }
            }
        }
    }
    if chord.code == "Tab" && chord.shift {
        chord.code = "BackTab".into();
        chord.shift = false;
    }
    if chord.code == "BackTab" {
        chord.shift = false;
    }
    Some(chord)
}

struct OneShot {
    locked: BTreeSet<String>,
    armed: Option<String>,
    current_key: Option<String>,
    current_locked: bool,
    keymap: Keymap,
    message_rects: Vec<Rect>,
}

impl OneShot {
    fn style() -> Style {
        Style {
            fg: Color::Default,
            bg: Color::Default,
            modifiers: Modifiers {
                dim: true,
                ..Modifiers::default()
            },
        }
    }

    fn say(&mut self, api: &mut Api, message: impl Into<String>, error: bool) {
        let message = message.into();
        // The tag layer covers the left 20 columns of the status row; indent
        // locked-chat status text so it stays readable to the right of it.
        let message = if self.current_locked {
            format!("{}{message}", " ".repeat(22))
        } else {
            message
        };
        let _ = api.host_call(
            "ui.status",
            json!({"message": message, "error": error}),
        );
    }

    fn persist(&self, api: &mut Api) {
        if let Err(e) = api.settings_set(SETTINGS_KEY, locked_value(&self.locked)) {
            api.log(
                "warn",
                "one-shot: could not persist locked chats",
                json!({"error": e.message}),
            );
        }
    }

    fn refresh(&mut self, api: &mut Api) {
        let Ok(chat) = api.read("chat", json!({})) else {
            return;
        };
        let key = chat_key(&chat);
        let legacy = legacy_locked(&chat);
        self.current_key = key.clone();
        self.current_locked = key
            .as_ref()
            .is_some_and(|k| self.locked.contains(k) || legacy);
    }

    fn can_lock(&mut self, api: &mut Api) -> bool {
        self.refresh(api);
        self.current_key.is_some()
    }
}

impl Plugin for OneShot {
    const ID: &'static str = "dev.qxb3.tarpi-one-shot";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self {
        Self {
            locked: BTreeSet::new(),
            armed: None,
            current_key: None,
            current_locked: false,
            keymap: Keymap::defaults(),
            message_rects: Vec::new(),
        }
    }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        if let Ok(settings) = api.settings_get(SETTINGS_KEY) {
            self.locked = load_locked(settings);
        }
        self.keymap = Keymap::load();
        api.register_command(CommandRegistration {
            name: "one-shot".into(),
            aliases: vec![],
            description: "lock this chat (permanent)".into(),
            usage: None,
            args_schema: json!({"type": "object"}),
            hidden: false,
        });
        for hook in [
            "app.ready",
            "session.open.after",
            "composer.submit.before",
            "command.before",
            "generation.before",
            "input.key.capture",
            "input.mouse.capture",
        ] {
            api.register_hook(hook, 0);
        }
        for op in [
            "message.edit",
            "message.update",
            "message.delete",
            "message.undo",
            "message.swipe_next",
            "message.swipe_prev",
            "message.swipe_add",
            "message.swipe_delete",
            "message.branch",
            "chat.summary",
            "greeting.add",
            "greeting.select",
            "greeting.delete",
            "generation.regenerate",
            "generation.swipe",
            "generation.continue",
        ] {
            api.register_hook(&format!("operation.{op}.before"), 0);
        }
        api.register_layer(LayerRegistration {
            id: "one-shot-tag".into(),
            band: LayerBand::Hud,
            z_index: 100,
            anchor: Anchor::Status,
            clip: None,
            width: Some(Constraint::Fixed(20)),
            height: Some(Constraint::Fixed(1)),
        });
        Ok(())
    }

    fn command(&mut self, api: &mut Api, name: &str, _args: Value) -> PluginResult<Value> {
        if name != "one-shot" {
            return Err(format!("unknown command {name}").into());
        }
        if !self.can_lock(api) {
            return Err("no open chat".into());
        }
        let key = self.current_key.clone().unwrap();
        if self.current_locked {
            self.say(api, "this chat is already one-shot", false);
            return Ok(json!({"locked": true, "already": true}));
        }
        let generating = api
            .read("app", json!({}))
            .ok()
            .and_then(|v| v.get("generating").and_then(Value::as_bool))
            .unwrap_or(false);
        if generating {
            self.say(
                api,
                "finish what you are doing first, then /one-shot",
                false,
            );
            return Ok(json!({"locked": false, "busy": true}));
        }
        if self.armed.as_deref() != Some(key.as_str()) {
            self.armed = Some(key);
            self.say(
                api,
                "this chat will lose editing, undo, regen, swipes and branches for good \u{2014} type /one-shot again to confirm",
                true,
            );
            return Ok(json!({"armed": true}));
        }
        self.armed = None;
        self.locked.insert(key.clone());
        self.persist(api);
        self.current_key = Some(key);
        self.current_locked = true;
        self.say(api, "this chat is now one-shot", false);
        let _ = api.host_call("ui.redraw", json!({}));
        Ok(json!({"locked": true}))
    }

    fn hook(&mut self, api: &mut Api, hook: &str, payload: Value) -> PluginResult<HookOutcome> {
        match hook {
            "app.ready" | "session.open.after" => {
                self.keymap = Keymap::load();
                self.refresh(api);
                let _ = api.host_call("ui.redraw", json!({}));
            }
            "composer.submit.before" => {
                self.refresh(api);
                let text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if text != "/one-shot" {
                    self.armed = None;
                }
            }
            "command.before" => {
                self.refresh(api);
                let command = payload
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_lowercase();
                if self.current_locked {
                    if let Some(what) = blocked_command(&command) {
                        return Ok(HookOutcome::Cancel {
                            reason: format!("this chat is one-shot: {what} is turned off"),
                        });
                    }
                }
            }
            "generation.before" => {
                if let Some(what) = payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .and_then(blocked_generation_kind)
                {
                    self.refresh(api);
                    if self.current_locked {
                        return Ok(HookOutcome::Cancel {
                            reason: format!("this chat is one-shot: {what} is turned off"),
                        });
                    }
                }
            }
            other if other.starts_with("operation.") && other.ends_with(".before") => {
                let op = &other["operation.".len()..other.len() - ".before".len()];
                if let Some(what) = blocked_operation(op) {
                    self.refresh(api);
                    if self.current_locked {
                        return Ok(HookOutcome::Cancel {
                            reason: format!("this chat is one-shot: {what} is turned off"),
                        });
                    }
                }
            }
            _ => {}
        }
        Ok(HookOutcome::Pass)
    }

    fn input(&mut self, api: &mut Api, event: InputEvent) -> PluginResult<InputDecision> {
        match self.key_decision(api, &event) {
            InputDecision::Pass => {
                if self.mouse_input(api, &event) {
                    Ok(InputDecision::Consume)
                } else {
                    Ok(InputDecision::Pass)
                }
            }
            decision => Ok(decision),
        }
    }

    fn surface(&mut self, _api: &mut Api, request: SurfaceRequest) -> PluginResult<SurfaceResponse> {
        let mut response = SurfaceResponse::default();
        if request.surface == "layer:one-shot-tag" {
            self.message_rects = request.geometry.messages.values().copied().collect();
            if request.action == "render" && self.current_locked {
                response.ops.push(SurfaceOp::Text {
                    x: request.rect.x,
                    y: request.rect.y,
                    text: TAG.to_string(),
                    style: Self::style(),
                });
            }
        }
        Ok(response)
    }
}

impl OneShot {
    fn key_decision(&mut self, api: &mut Api, event: &InputEvent) -> InputDecision {
        let InputEvent::Key { kind, .. } = event else {
            return InputDecision::Pass;
        };
        if kind == "Release" {
            return InputDecision::Pass;
        }
        self.refresh(api);
        if !self.current_locked {
            return InputDecision::Pass;
        }
        let app = api.read("app", json!({})).unwrap_or(Value::Null);
        let in_chat = app.get("mode").and_then(Value::as_str) == Some("chat")
            && app.get("surface").map(Value::is_null).unwrap_or(true);
        if !in_chat {
            return InputDecision::Pass;
        }
        let generating = app
            .get("generating")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let draft = app.get("draft").and_then(Value::as_str).unwrap_or("");
        if self.keymap.matches("stop", event) && generating {
            self.say(
                api,
                "one-shot chat: a reply that is being written can't be stopped \u{2014} wait for it to finish",
                false,
            );
            return InputDecision::Consume;
        }
        if self.keymap.matches("edit_last", event) || self.keymap.matches("edit_user", event) {
            self.say(api, "this chat is one-shot: editing is turned off", false);
            return InputDecision::Consume;
        }
        if self.keymap.matches("regenerate", event) {
            self.say(
                api,
                "this chat is one-shot: regenerate is turned off",
                false,
            );
            return InputDecision::Consume;
        }
        if self.keymap.matches("continue", event) {
            self.say(api, "this chat is one-shot: continue is turned off", false);
            return InputDecision::Consume;
        }
        if (self.keymap.matches("swipe_prev", event) || self.keymap.matches("swipe_next", event))
            && draft.is_empty()
        {
            self.say(api, "this chat is one-shot: swipes is turned off", false);
            return InputDecision::Consume;
        }
        if (self.keymap.matches("branch_prev", event)
            || self.keymap.matches("branch_next", event))
            && draft.is_empty()
        {
            self.say(
                api,
                "this chat is one-shot: branching is turned off",
                false,
            );
            return InputDecision::Consume;
        }
        InputDecision::Pass
    }

    fn mouse_input(&mut self, api: &mut Api, event: &InputEvent) -> bool {
        let InputEvent::Mouse {
            kind,
            x,
            y,
            button,
            ..
        } = event
        else {
            return false;
        };
        if kind != "down" || button.as_deref() != Some("left") {
            return false;
        }
        self.refresh(api);
        if !self.current_locked {
            return false;
        }
        if self
            .message_rects
            .iter()
            .any(|r| r.contains(*x, *y))
        {
            self.say(api, "this chat is one-shot: editing is turned off", false);
            return true;
        }
        false
    }
}

export!(OneShot);

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event(code: &str, ch: Option<char>, mods: &[&str]) -> InputEvent {
        InputEvent::Key {
            code: code.into(),
            char: ch,
            modifiers: mods.iter().map(|s| s.to_string()).collect(),
            kind: "Press".into(),
        }
    }

    #[test]
    fn chat_keys_and_legacy_metadata() {
        let chat = json!({
            "avatar": "Tarpi.png",
            "file": "Tarpi01",
            "header": {"chat_metadata": {"tarpi_one_shot": true}}
        });
        assert_eq!(chat_key(&chat).as_deref(), Some("Tarpi.png/Tarpi01"));
        assert!(legacy_locked(&chat));
        assert!(!legacy_locked(&json!({"header": {"chat_metadata": {}}})));
    }

    #[test]
    fn settings_accept_lists_and_maps() {
        let from_list = load_locked(json!(["a/b", 3, "c/d"]));
        assert_eq!(from_list.len(), 2);
        assert!(from_list.contains("a/b"));
        let from_map = load_locked(json!({"a/b": true, "c/d": false}));
        assert_eq!(from_map.len(), 1);
        assert!(from_map.contains("a/b"));
    }

    #[test]
    fn commands_operations_and_generations_are_mapped() {
        assert_eq!(blocked_command("undo"), Some("undo"));
        assert_eq!(blocked_command("u"), Some("undo"));
        assert_eq!(blocked_command("regen"), Some("regenerate"));
        assert_eq!(blocked_command("summarize"), Some("branching (summarize)"));
        assert_eq!(blocked_command("next"), None);
        assert_eq!(blocked_operation("message.edit"), Some("editing"));
        assert_eq!(blocked_operation("message.branch"), Some("branching"));
        assert_eq!(blocked_operation("chat.save"), None);
        assert_eq!(blocked_generation_kind("swipe"), Some("swipes"));
        assert_eq!(blocked_generation_kind("normal"), None);
    }

    #[test]
    fn keymap_defaults_and_config_override() {
        let map = Keymap::defaults();
        assert!(map.matches("regenerate", &key_event("Char", Some('r'), &["CTRL"])));
        assert!(map.matches("stop", &key_event("Esc", None, &[])));
        assert!(map.matches("branch_next", &key_event("Right", None, &["CTRL"])));
        assert!(!map.matches("swipe_next", &key_event("Right", None, &["CTRL"])));

        let chord = parse_chord("ctrl+shift+left").unwrap();
        assert_eq!(chord.code, "Left");
        assert!(chord.ctrl && chord.shift && !chord.alt);
        let chord = parse_chord("pgdn").unwrap();
        assert_eq!(chord.code, "PageDown");
        let chord = parse_chord("shift+tab").unwrap();
        assert_eq!(chord.code, "BackTab");
        assert!(!chord.shift);
    }
}
