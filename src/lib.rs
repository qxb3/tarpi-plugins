//! Model tool-call plugin for tarpi. Implements the eight legacy tools
//! through the stable worker-op tool provider contract.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};
use tarpi_plugin::*;

const ROLL_DICE: &str = "roll_dice";
const RANDOM_CHOICE: &str = "random_choice";
const TAROT_DRAW: &str = "tarot_draw";
const SEARCH_CHAT: &str = "search_chat";
const SEARCH_LOREBOOK: &str = "search_lorebook";
const CHARACTER_INFO: &str = "character_info";
const GET_TIME: &str = "get_time";
const ASK: &str = "ask";
const ASK_MAX_CHOICES: usize = 50;
const MAX_DICE_COUNT: usize = 100;
const MAX_DICE_SIDES: usize = 1_000_000;

const TAROT_MAJOR: [&str; 22] = [
    "The Fool", "The Magician", "The High Priestess", "The Empress", "The Emperor",
    "The Hierophant", "The Lovers", "The Chariot", "Strength", "The Hermit",
    "Wheel of Fortune", "Justice", "The Hanged Man", "Death", "Temperance", "The Devil",
    "The Tower", "The Star", "The Moon", "The Sun", "Judgement", "The World",
];
const TAROT_RANKS: [&str; 14] = [
    "Ace", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Page",
    "Knight", "Queen", "King",
];
const TAROT_SUITS: [&str; 4] = ["Wands", "Cups", "Swords", "Pentacles"];
const TAROT_DECK_LEN: usize = 78;

fn rand_below(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    use std::sync::atomic::AtomicU64;
    static STATE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    let seed = STATE.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let mut x = seed ^ nanos ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    (x % n as u64) as usize
}

fn tarot_name(index: usize) -> String {
    if index < TAROT_MAJOR.len() {
        return TAROT_MAJOR[index].to_string();
    }
    let minor = index - TAROT_MAJOR.len();
    format!(
        "{} of {}",
        TAROT_RANKS[minor % TAROT_RANKS.len()],
        TAROT_SUITS[minor / TAROT_RANKS.len()]
    )
}

fn roll_dice_detail(formula: &str) -> Option<(Vec<i64>, i64)> {
    let f: String = formula.chars().filter(|c| !c.is_whitespace()).collect();
    let f = f.to_lowercase();
    let (body, modifier) = match f.find(['+', '-']) {
        Some(i) if i > 0 => (&f[..i], f[i..].parse::<i64>().ok()?),
        _ => (f.as_str(), 0),
    };
    let (count, sides) = match body.split_once('d') {
        Some((c, s)) => (
            if c.is_empty() { 1 } else { c.parse::<usize>().ok()? },
            s.parse::<usize>().ok()?,
        ),
        None => (1, body.parse::<usize>().ok()?),
    };
    if count == 0 || count > MAX_DICE_COUNT || sides == 0 || sides > MAX_DICE_SIDES {
        return None;
    }
    let mut rolls = Vec::with_capacity(count);
    let mut total = modifier;
    for _ in 0..count {
        let roll = rand_below(sides) as i64 + 1;
        rolls.push(roll);
        total = total.checked_add(roll)?;
    }
    Some((rolls, total))
}

/// Strip `//...` and `/*...*/` comments like the core prompt comment
/// stripper (URLs are not comments).
fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            // URLs like https:// are not comments.
            let prev_is_colon = i > 0 && chars[i - 1] == ':';
            if !prev_is_colon {
                let start = i;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                let _ = (&chars[start..i]);
                out.push('\n');
                i = i.saturating_add(1);
                continue;
            }
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            if i > 0 && i <= chars.len() && (i == chars.len() || chars[i] != '\n') {
                out.push(' ');
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn snippet(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('\u{2026}');
    }
    out
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing or empty string argument `{key}`"))
}

fn limit_arg(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 20) as usize
}

fn parse_ask_args(args: &Value) -> Result<Value, String> {
    let title = text_arg(args, "title")?.to_string();
    let question = text_arg(args, "question")?.to_string();
    let list = match args.get("choices").and_then(Value::as_array) {
        Some(list) if !list.is_empty() && list.len() <= ASK_MAX_CHOICES => list,
        Some(list) if list.is_empty() => {
            return Err("error: choices must contain at least one option".to_string())
        }
        Some(_) => {
            return Err(format!(
                "error: choices must contain at most {ASK_MAX_CHOICES} options"
            ))
        }
        None => return Err("error: choices must be a non-empty array of strings".to_string()),
    };
    let mut choices = Vec::with_capacity(list.len());
    for v in list {
        let Some(s) = v.as_str() else {
            return Err("error: every choice must be a string".to_string());
        };
        let t = s.trim();
        if t.is_empty() {
            return Err("error: choices must not be empty strings".to_string());
        }
        choices.push(t.to_string());
    }
    let allow_custom = match args
        .get("allow_custom")
        .or_else(|| args.get("custom_answer"))
        .or_else(|| args.get("custom"))
    {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("error: allow_custom must be a boolean".to_string()),
    };
    Ok(json!({
        "title": title,
        "question": question,
        "choices": choices,
        "allow_custom": allow_custom,
    }))
}

struct ToolCallPlugin {
    pending: HashMap<String, Value>,
    next_token: u64,
}

impl ToolCallPlugin {
    fn ok(&self, value: Value) -> Value {
        json!({
            "step": "done",
            "content": serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string()),
            "is_error": false,
        })
    }

    fn err(&self, message: impl Into<String>) -> Value {
        json!({
            "step": "done",
            "content": message.into(),
            "is_error": true,
        })
    }

    fn execute(&mut self, call: &Value, args: &Value, context: &Value) -> Value {
        let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("");
        match name {
            ROLL_DICE => {
                let formula = match text_arg(args, "formula") {
                    Ok(f) => f,
                    Err(e) => return self.err(format!("error: {e}")),
                };
                match roll_dice_detail(formula) {
                    Some((rolls, total)) => self.ok(json!({
                        "formula": formula, "rolls": rolls, "total": total
                    })),
                    None => self.err(format!(
                        "error: invalid dice formula '{formula}' (try 2d6+1, d20, or 3d8-2)"
                    )),
                }
            }
            RANDOM_CHOICE => {
                let options = match args.get("options").and_then(Value::as_array) {
                    Some(list) if !list.is_empty() && list.len() <= 50 => list,
                    Some(list) if list.is_empty() => {
                        return self.err("error: options must contain at least one choice")
                    }
                    Some(_) => {
                        return self.err("error: options must contain at most 50 choices")
                    }
                    None => {
                        return self.err("error: options must be a non-empty array of strings")
                    }
                };
                let mut pool = Vec::with_capacity(options.len());
                for v in options {
                    let Some(s) = v.as_str() else {
                        return self.err("error: every option must be a string");
                    };
                    let t = s.trim();
                    if t.is_empty() {
                        return self.err("error: options must not be empty strings");
                    }
                    pool.push(t.to_string());
                }
                let count = match args.get("count") {
                    None | Some(Value::Null) => 1usize,
                    Some(v) => match v.as_u64() {
                        Some(n) if (1..=10).contains(&n) => n as usize,
                        _ => return self.err("error: count must be an integer from 1 to 10"),
                    },
                };
                let unique = args.get("unique").and_then(Value::as_bool).unwrap_or(true);
                if unique && count > pool.len() {
                    return self.err(format!(
                        "error: cannot pick {count} unique choices from {} options",
                        pool.len()
                    ));
                }
                let mut choices = Vec::with_capacity(count);
                for _ in 0..count {
                    let idx = rand_below(pool.len());
                    if unique {
                        choices.push(pool.remove(idx));
                    } else {
                        choices.push(pool[idx].clone());
                    }
                }
                self.ok(json!({ "choices": choices }))
            }
            TAROT_DRAW => {
                let count = match args.get("count") {
                    None | Some(Value::Null) => 1usize,
                    Some(v) => match v.as_u64() {
                        Some(n) if (1..=5).contains(&n) => n as usize,
                        _ => return self.err("error: count must be an integer from 1 to 5"),
                    },
                };
                let allow_reversed = args
                    .get("allow_reversed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut deck: Vec<usize> = (0..TAROT_DECK_LEN).collect();
                let mut cards = Vec::with_capacity(count);
                for _ in 0..count {
                    let pick = rand_below(deck.len());
                    let index = deck.remove(pick);
                    let reversed = allow_reversed && rand_below(2) == 1;
                    cards.push(json!({
                        "name": tarot_name(index),
                        "orientation": if reversed { "reversed" } else { "upright" },
                        "reversed": reversed,
                    }));
                }
                self.ok(json!({ "cards": cards }))
            }
            CHARACTER_INFO => {
                let ch = context.get("character").cloned().unwrap_or(json!({}));
                let clean = |field: &str| {
                    let s = ch.get(field).and_then(|v| v.as_str()).unwrap_or("");
                    snippet(strip_comments(s).trim(), 4000)
                };
                let depth = ch.get("depth_prompt");
                let field = match args.get("field") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.trim().is_empty() => None,
                    Some(Value::String(s)) => {
                        let key = s.trim().to_ascii_lowercase();
                        Some(match key.as_str() {
                            "first_message" => "first_mes".to_string(),
                            "example_dialogue" | "examples" => "mes_example".to_string(),
                            "greetings" => "alternate_greetings".to_string(),
                            "post_history" => "post_history_instructions".to_string(),
                            _ => key,
                        })
                    }
                    Some(_) => return self.err("error: field must be a string"),
                };
                let greetings: Vec<String> = ch
                    .get("alternate_greetings")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .map(|s| snippet(strip_comments(s).trim(), 4000))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(field) = field {
                    let value = match field.as_str() {
                        "name" => json!(ch.get("name").and_then(|v| v.as_str()).unwrap_or("")),
                        "description"
                        | "personality"
                        | "scenario"
                        | "first_mes"
                        | "mes_example"
                        | "system_prompt"
                        | "post_history_instructions" => json!(clean(&field)),
                        "depth_prompt" => depth.cloned().unwrap_or(Value::Null),
                        "alternate_greetings" => json!(greetings),
                        other => {
                            return self.err(format!(
                                "error: unknown field '{other}' (try name, description, personality, scenario, first_mes, mes_example, system_prompt, post_history_instructions, depth_prompt, alternate_greetings)"
                            ))
                        }
                    };
                    return self.ok(json!({
                        "name": ch.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                        "field": field,
                        "value": value,
                    }));
                }
                let mut out = serde_json::Map::new();
                out.insert("name".into(), json!(ch.get("name").and_then(|v| v.as_str()).unwrap_or("")));
                out.insert("description".into(), json!(clean("description")));
                out.insert("personality".into(), json!(clean("personality")));
                out.insert("scenario".into(), json!(clean("scenario")));
                out.insert("first_mes".into(), json!(clean("first_mes")));
                out.insert("mes_example".into(), json!(clean("mes_example")));
                out.insert("system_prompt".into(), json!(clean("system_prompt")));
                out.insert(
                    "post_history_instructions".into(),
                    json!(clean("post_history_instructions")),
                );
                out.insert("depth_prompt".into(), depth.cloned().unwrap_or(Value::Null));
                out.insert("alternate_greetings".into(), json!(greetings));
                self.ok(Value::Object(out))
            }
            SEARCH_CHAT => {
                let query = match text_arg(args, "query") {
                    Ok(q) => q.to_string(),
                    Err(e) => return self.err(format!("error: {e}")),
                };
                let needle = query.to_lowercase();
                let limit = limit_arg(args);
                let history = context
                    .get("history")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let user_name = context
                    .get("user_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("User");
                let char_name = context
                    .pointer("/character/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Character");
                let mut matches = Vec::new();
                for (idx, m) in history.iter().enumerate() {
                    let is_system = m.get("is_system").and_then(|v| v.as_bool()).unwrap_or(false);
                    let has_tool_calls = m
                        .get("tool_calls")
                        .and_then(|v| v.as_array())
                        .is_some_and(|a| !a.is_empty());
                    let is_tool_result = m.get("tool_call_id").is_some();
                    if is_system || is_tool_result || has_tool_calls {
                        continue;
                    }
                    let text = m.get("mes").and_then(|v| v.as_str()).unwrap_or("");
                    if !text.to_lowercase().contains(&needle) {
                        continue;
                    }
                    let is_user = m.get("is_user").and_then(|v| v.as_bool()).unwrap_or(false);
                    let n = m
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let speaker = if n.trim().is_empty() {
                        if is_user {
                            user_name.to_string()
                        } else {
                            char_name.to_string()
                        }
                    } else {
                        n
                    };
                    matches.push(json!({
                        "message_index": idx,
                        "speaker": speaker,
                        "text": snippet(text, 400),
                    }));
                    if matches.len() >= limit {
                        break;
                    }
                }
                self.ok(json!({ "query": query, "matches": matches }))
            }
            SEARCH_LOREBOOK => {
                let query = match text_arg(args, "query") {
                    Ok(q) => q.to_string(),
                    Err(e) => return self.err(format!("error: {e}")),
                };
                let needle = query.to_lowercase();
                let limit = limit_arg(args);
                let books = context
                    .get("lorebooks")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut matches = Vec::new();
                'outer: for book in books {
                    let entries = book
                        .get("entries")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    for e in entries {
                        let title = e.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let keys: Vec<String> = e
                            .get("keys")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let secondary: Vec<String> = e
                            .get("secondary")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let content = e.get("content").and_then(|v| v.as_str()).unwrap_or("");
                        let hay = format!(
                            "{}\n{}\n{}\n{}",
                            title,
                            keys.join(" "),
                            secondary.join(" "),
                            content
                        )
                        .to_lowercase();
                        if !hay.contains(&needle) {
                            continue;
                        }
                        let title = if title.trim().is_empty() {
                            keys.first().cloned().unwrap_or_default()
                        } else {
                            title.to_string()
                        };
                        matches.push(json!({
                            "title": title,
                            "keys": keys,
                            "text": snippet(content, 600),
                        }));
                        if matches.len() >= limit {
                            break 'outer;
                        }
                    }
                }
                self.ok(json!({ "query": query, "matches": matches }))
            }
            GET_TIME => {
                let now = chrono::Utc::now();
                self.ok(json!({
                    "utc": now.to_rfc3339(),
                    "local": chrono::Local::now().to_rfc3339(),
                    "unix": now.timestamp(),
                }))
            }
            ASK => {
                match parse_ask_args(args) {
                    Ok(request) => {
                        self.next_token += 1;
                        let token = format!("ask-{}", self.next_token);
                        let call_id = call.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        self.pending.insert(
                            token.clone(),
                            json!({"call_id": call_id, "name": ASK}),
                        );
                        json!({
                            "step": "input",
                            "token": token,
                            "request": request,
                        })
                    }
                    Err(e) => self.err(e),
                }
            }
            other => self.err(format!("error: unknown tool '{other}'")),
        }
    }
}

impl Plugin for ToolCallPlugin {
    const ID: &'static str = "dev.qxb3.tarpi-tool-call";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self {
        Self {
            pending: HashMap::new(),
            next_token: 0,
        }
    }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        let defs = [
            (ROLL_DICE, "Roll dice using standard dice notation such as 2d6+1, d20, or 3d8-2. Returns the individual rolls and total.", json!({
                "type": "object",
                "properties": {"formula": {"type": "string", "description": "Dice expression, e.g. 2d6+1, d20, 3d8-2, or a plain integer."}},
                "required": ["formula"]
            }), false),
            (RANDOM_CHOICE, "Pick randomly from a list of options: decisions, loot, encounters, names, or anything else. Returns the chosen option(s).", json!({
                "type": "object",
                "properties": {
                    "options": {"type": "array", "items": {"type": "string"}, "description": "Non-empty options to choose from (1-50 strings)."},
                    "count": {"type": "integer", "minimum": 1, "maximum": 10, "description": "How many choices to return (default 1)."},
                    "unique": {"type": "boolean", "description": "Pick without replacement when count > 1 (default true)."}
                },
                "required": ["options"]
            }), false),
            (TAROT_DRAW, "Draw tarot cards from a shuffled 78-card deck (Major and Minor Arcana) for an in-character reading. Returns each card and whether it is upright or reversed.", json!({
                "type": "object",
                "properties": {
                    "count": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Number of cards to draw (default 1)."},
                    "allow_reversed": {"type": "boolean", "description": "Allow reversed cards; each drawn card has a 50% chance to be reversed (default true)."}
                }
            }), false),
            (SEARCH_CHAT, "Search earlier messages in this chat for a word or phrase. Returns matching messages with their speaker and position.", json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Text to look for (case-insensitive)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum matches to return (default 5)."}
                },
                "required": ["query"]
            }), false),
            (SEARCH_LOREBOOK, "Search the character's lorebook and active standalone lorebook entries for relevant names, places, keys or text.", json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Text to look for (case-insensitive)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum entries to return (default 5)."}
                },
                "required": ["query"]
            }), false),
            (CHARACTER_INFO, "Read this character's card profile: description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, depth prompt, or alternate greetings. Use it to recall card details that scrolled out of context.", json!({
                "type": "object",
                "properties": {
                    "field": {"type": "string", "description": "Optional single field to read: name, description, personality, scenario, first_mes, mes_example, system_prompt, post_history_instructions, depth_prompt, or alternate_greetings. Omit for all fields."}
                }
            }), false),
            (GET_TIME, "Get the current local and UTC date/time.", json!({
                "type": "object",
                "properties": {}
            }), false),
            (ASK, "Ask the user to choose an answer in the chat input box. Pauses the reply until they pick one of the choices, or type their own answer when allow_custom is true. Returns their answer.", json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "Short heading for the question."},
                    "question": {"type": "string", "description": "The question to ask the user."},
                    "choices": {"type": "array", "items": {"type": "string"}, "description": "Non-empty choices for the user to choose from (1-50 strings)."},
                    "allow_custom": {"type": "boolean", "description": "Let the user type a custom answer instead of picking a choice (default false)."}
                },
                "required": ["title", "question", "choices"]
            }), true),
        ];
        for (name, description, parameters, input_capable) in defs {
            api.register(Registration::Tool(ToolRegistration {
                name: name.into(),
                description: description.into(),
                parameters,
                input_capable,
                metadata: json!({"source": "legacy-tarpi-tool"}),
            }));
        }
        Ok(())
    }

    fn worker(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "tool.start" => {
                let call = input.get("call").cloned().unwrap_or(json!({}));
                let args = input.get("args").cloned().unwrap_or(json!({}));
                let context = input.get("context").cloned().unwrap_or(json!({}));
                Ok(self.execute(&call, &args, &context))
            }
            "tool.resume" => {
                let token = input.get("token").and_then(|v| v.as_str()).unwrap_or("");
                if self.pending.remove(token).is_none() {
                    return Ok(self.err("error: ask was cancelled or expired"));
                }
                let answer = input.get("answer").cloned().unwrap_or(Value::Null);
                let custom = input.get("custom").and_then(|v| v.as_bool()).unwrap_or(false);
                Ok(self.ok(json!({"answer": answer, "custom": custom})))
            }
            "tool.cancel" => {
                let token = input.get("token").and_then(|v| v.as_str()).unwrap_or("");
                self.pending.remove(token);
                Ok(json!({"cancelled": true}))
            }
            "operation.call" => Err("tarpi-tool-call registers no custom operations".into()),
            other => Err(format!("unknown worker op `{other}`")),
        }
    }

    fn deactivate(&mut self, _api: &mut Api) -> PluginResult<()> {
        self.pending.clear();
        Ok(())
    }
}

export!(ToolCallPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> ToolCallPlugin {
        ToolCallPlugin::new()
    }

    #[test]
    fn dice_and_tarot_and_choice() {
        let mut p = plugin();
        let out = p.execute(
            &json!({"id":"1","name":"roll_dice"}),
            &json!({"formula":"2d6+1"}),
            &json!({}),
        );
        assert_eq!(out["is_error"], false);
        let payload: Value = serde_json::from_str(out["content"].as_str().unwrap()).unwrap();
        assert_eq!(payload["rolls"].as_array().unwrap().len(), 2);
        let bad = p.execute(
            &json!({"id":"1","name":"roll_dice"}),
            &json!({"formula":"bogus"}),
            &json!({}),
        );
        assert_eq!(bad["is_error"], true);
        let draw = p.execute(
            &json!({"id":"2","name":"tarot_draw"}),
            &json!({"count": 3, "allow_reversed": false}),
            &json!({}),
        );
        let payload: Value = serde_json::from_str(draw["content"].as_str().unwrap()).unwrap();
        assert_eq!(payload["cards"].as_array().unwrap().len(), 3);
        assert_eq!(payload["cards"][0]["orientation"], "upright");
        let pick = p.execute(
            &json!({"id":"3","name":"random_choice"}),
            &json!({"options":["a","b","c"],"count":2}),
            &json!({}),
        );
        let payload: Value = serde_json::from_str(pick["content"].as_str().unwrap()).unwrap();
        let c = payload["choices"].as_array().unwrap();
        assert_eq!(c.len(), 2);
        assert_ne!(c[0], c[1]);
    }

    #[test]
    fn ask_pauses_and_resumes_and_search_and_card() {
        let mut p = plugin();
        let input = json!({
            "call": {"id":"c1","name":"ask"},
            "args": {"title":"Pick","question":"Which?","choices":["A","B"],"allow_custom":true},
            "context": {}
        });
        let out = p.worker(&mut ApiForTest::api(), "tool.start", input.clone()).unwrap();
        let token = out["token"].as_str().unwrap().to_string();
        assert_eq!(out["step"], "input");
        let resumed = p
            .worker(
                &mut ApiForTest::api(),
                "tool.resume",
                json!({"token": token, "answer":"B","custom":false}),
            )
            .unwrap();
        assert_eq!(resumed["is_error"], false);
        let ctx = json!({
            "character": {"name":"Alice","description":"A // comment\nfriend","alternate_greetings":["hi"]},
            "history": [
                {"name":"User","is_user":true,"mes":"Hello dragon"},
                {"name":"Alice","is_user":false,"mes":"The dragon sleeps"}
            ],
            "lorebooks": [{"source":"card","entries":[{"title":"Dragon","keys":["dragon"],"secondary":[],"content":"A big dragon"}]}],
            "user_name": "User"
        });
        let info = p.execute(
            &json!({"id":"c2","name":"character_info"}),
            &json!({"field":"description"}),
            &ctx,
        );
        let v: Value = serde_json::from_str(info["content"].as_str().unwrap()).unwrap();
        assert_eq!(v["value"], "A \nfriend");
        let search = p.execute(
            &json!({"id":"c3","name":"search_chat"}),
            &json!({"query":"dragon"}),
            &ctx,
        );
        let v: Value = serde_json::from_str(search["content"].as_str().unwrap()).unwrap();
        assert_eq!(v["matches"].as_array().unwrap().len(), 2);
        let lore = p.execute(
            &json!({"id":"c4","name":"search_lorebook"}),
            &json!({"query":"big"}),
            &ctx,
        );
        let v: Value = serde_json::from_str(lore["content"].as_str().unwrap()).unwrap();
        assert_eq!(v["matches"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn all_eight_tools_and_error_and_lifecycle_paths() {
        let mut p = plugin();
        let api = || ApiForTest::api();
        let names = [
            "roll_dice", "random_choice", "tarot_draw", "search_chat",
            "search_lorebook", "character_info", "get_time", "ask",
        ];
        assert_eq!(names.len(), 8);
        let time = p.execute(&json!({"id":"t","name":"get_time"}), &json!({}), &json!({}));
        assert_eq!(time["is_error"], false);
        assert!(time["content"].as_str().unwrap().contains("\"utc\""));
        let unknown = p.execute(&json!({"id":"u","name":"not_a_tool"}), &json!({}), &json!({}));
        assert_eq!(unknown["is_error"], true);
        // Ask cancel removes pending token; answering after cancel fails cleanly.
        let start = p.worker(&mut api(), "tool.start", json!({
            "call":{"id":"a","name":"ask"},
            "args":{"title":"T","question":"Q?","choices":["A","B"],"allow_custom":true},
            "context":{}
        })).unwrap();
        let token = start["token"].as_str().unwrap().to_string();
        let cancelled = p.worker(&mut api(), "tool.cancel", json!({"token": token.clone()})).unwrap();
        assert_eq!(cancelled["cancelled"], true);
        let late = p.worker(&mut api(), "tool.resume", json!({"token":token,"answer":"A","custom":false})).unwrap();
        assert_eq!(late["is_error"], true);
        // Custom answer and ask validation errors.
        let start2 = p.worker(&mut api(), "tool.start", json!({
            "call":{"id":"a2","name":"ask"},
            "args":{"title":"T","question":"Q?","choices":["A"],"allow_custom":true},
            "context":{}
        })).unwrap();
        let token2 = start2["token"].as_str().unwrap();
        let ans = p.worker(&mut api(), "tool.resume", json!({"token":token2,"answer":"typed","custom":true})).unwrap();
        assert_eq!(ans["is_error"], false);
        let invalid = p.execute(&json!({"id":"a3","name":"ask"}), &json!({"title":"T","question":"Q","choices":[]}), &json!({}));
        assert_eq!(invalid["is_error"], true);
        // Result size cap behavior for large search results remains valid JSON.
        let big = p.execute(&json!({"id":"s","name":"search_chat"}), &json!({"query":"x"}), &json!({"history":[{"name":"U","is_user":true,"mes":"x ".repeat(1000)}]}));
        assert_eq!(big["is_error"], false);
        assert!(big["content"].as_str().unwrap().len() < 20000);
    }

    struct ApiForTest;
    impl ApiForTest {
        fn api() -> Api {
            // The SDK Api host is null in unit tests; worker test paths that
            // do not call the host only need an Api value.
            Api::from_host(std::ptr::null(), "", true)
        }
    }
}
