use serde_json::{Value, json};

pub(super) const ALT: u8 = 1;
pub(super) const CONTROL: u8 = 2;
pub(super) const META: u8 = 4;
pub(super) const SHIFT: u8 = 8;

const NAMED_KEYS: &[(&str, u32)] = &[
    ("Backspace", 8),
    ("Tab", 9),
    ("Enter", 13),
    ("Shift", 16),
    ("Control", 17),
    ("Alt", 18),
    ("Pause", 19),
    ("CapsLock", 20),
    ("Escape", 27),
    (" ", 32),
    ("PageUp", 33),
    ("PageDown", 34),
    ("End", 35),
    ("Home", 36),
    ("ArrowLeft", 37),
    ("ArrowUp", 38),
    ("ArrowRight", 39),
    ("ArrowDown", 40),
    ("Insert", 45),
    ("Delete", 46),
    ("Meta", 91),
    ("ContextMenu", 93),
    ("F1", 112),
    ("F2", 113),
    ("F3", 114),
    ("F4", 115),
    ("F5", 116),
    ("F6", 117),
    ("F7", 118),
    ("F8", 119),
    ("F9", 120),
    ("F10", 121),
    ("F11", 122),
    ("F12", 123),
];

const PUNCTUATION: &[(char, u32)] = &[
    (';', 186),
    (':', 186),
    ('=', 187),
    ('+', 187),
    (',', 188),
    ('<', 188),
    ('-', 189),
    ('_', 189),
    ('.', 190),
    ('>', 190),
    ('/', 191),
    ('?', 191),
    ('`', 192),
    ('~', 192),
    ('[', 219),
    ('{', 219),
    ('\\', 220),
    ('|', 220),
    (']', 221),
    ('}', 221),
    ('\'', 222),
    ('"', 222),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyChord {
    pub key: String,
    pub code: String,
    pub modifiers: u8,
}

pub(super) fn parse_chord(text: &str) -> Option<KeyChord> {
    let parts: Vec<&str> = text.split('+').collect();
    let (modifier_parts, key) = match parts.as_slice() {
        [.., "", ""] => (&parts[..parts.len() - 2], "+"),
        [modifiers @ .., key] => (modifiers, *key),
        [] => return None,
    };
    let mut modifiers = 0;
    for part in modifier_parts {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "alt" | "option" => ALT,
            "control" | "ctrl" => CONTROL,
            "meta" | "command" | "cmd" => META,
            "shift" => SHIFT,
            _ => return None,
        };
    }
    let key = canonical_key(key)?;
    Some(KeyChord {
        code: code_for(&key),
        key,
        modifiers,
    })
}

fn canonical_key(key: &str) -> Option<String> {
    if key.chars().count() == 1 {
        return Some(key.to_owned());
    }
    let aliases = [
        ("esc", "Escape"),
        ("space", " "),
        ("return", "Enter"),
        ("del", "Delete"),
    ];
    if let Some((_, name)) = aliases
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(key))
    {
        return Some((*name).to_owned());
    }
    NAMED_KEYS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(name, _)| (*name).to_owned())
}

fn code_for(key: &str) -> String {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
        (Some(' '), None) => "Space".to_owned(),
        _ => key.to_owned(),
    }
}

pub(super) fn virtual_key_code(key: &str, code: &str) -> u32 {
    if let Some(letter) = code.strip_prefix("Key").filter(|rest| rest.len() == 1) {
        return u32::from(letter.as_bytes()[0].to_ascii_uppercase());
    }
    if let Some(digit) = code.strip_prefix("Digit").filter(|rest| rest.len() == 1) {
        return u32::from(digit.as_bytes()[0]);
    }
    if let Some((_, value)) = NAMED_KEYS.iter().find(|(name, _)| *name == key) {
        return *value;
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => u32::from(c.to_ascii_uppercase()),
        (Some(c), None) if c.is_ascii_digit() => u32::from(c),
        (Some(c), None) => PUNCTUATION
            .iter()
            .find(|(symbol, _)| *symbol == c)
            .map_or(0, |(_, value)| *value),
        _ => 0,
    }
}

pub(super) fn key_text(key: &str, modifiers: u8) -> Option<String> {
    if modifiers & (CONTROL | META) != 0 {
        return None;
    }
    if key == "Enter" {
        return Some("\r".to_owned());
    }
    (key.chars().count() == 1).then(|| key.to_owned())
}

fn editing_commands(key: &str, modifiers: u8) -> Vec<&'static str> {
    if modifiers & (CONTROL | META) == 0 || modifiers & ALT != 0 {
        return Vec::new();
    }
    let shift = modifiers & SHIFT != 0;
    match (key.to_ascii_lowercase().as_str(), shift) {
        ("a", false) => vec!["selectAll"],
        ("c", false) => vec!["copy"],
        ("x", false) => vec!["cut"],
        ("v", false) => vec!["paste"],
        ("z", false) => vec!["undo"],
        ("z", true) | ("y", false) => vec!["redo"],
        _ => Vec::new(),
    }
}

pub(super) fn key_down_params(key: &str, code: &str, modifiers: u8, repeat: bool) -> Value {
    let text = key_text(key, modifiers);
    let mut params = json!({
        "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": virtual_key_code(key, code),
        "modifiers": modifiers,
        "autoRepeat": repeat,
    });
    if let Some(text) = text {
        params["text"] = Value::String(text.clone());
        params["unmodifiedText"] = Value::String(text);
    }
    let commands = editing_commands(key, modifiers);
    if !commands.is_empty() {
        params["commands"] = json!(commands);
    }
    params
}

pub(super) fn key_up_params(key: &str, code: &str, modifiers: u8) -> Value {
    json!({
        "type": "keyUp",
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": virtual_key_code(key, code),
        "modifiers": modifiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_modifiers_and_named_keys() {
        assert_eq!(
            parse_chord("Control+Shift+a"),
            Some(KeyChord {
                key: "a".into(),
                code: "KeyA".into(),
                modifiers: CONTROL | SHIFT,
            })
        );
        assert_eq!(
            parse_chord("enter").map(|chord| chord.key),
            Some("Enter".into())
        );
        assert_eq!(
            parse_chord("Esc").map(|chord| chord.key),
            Some("Escape".into())
        );
        assert_eq!(
            parse_chord("Control++").map(|chord| (chord.key, chord.modifiers)),
            Some(("+".into(), CONTROL))
        );
        assert_eq!(parse_chord("Hyper+a"), None);
        assert_eq!(parse_chord("NotAKey"), None);
    }

    #[test]
    fn printable_keys_insert_text_and_shortcuts_do_not() {
        let typed = key_down_params("a", "KeyA", 0, false);
        assert_eq!(typed["type"], "keyDown");
        assert_eq!(typed["text"], "a");
        assert_eq!(typed["windowsVirtualKeyCode"], 65);

        let enter = key_down_params("Enter", "Enter", 0, false);
        assert_eq!(enter["text"], "\r");
        assert_eq!(enter["windowsVirtualKeyCode"], 13);

        let select_all = key_down_params("a", "KeyA", META, false);
        assert_eq!(select_all["type"], "rawKeyDown");
        assert!(select_all.get("text").is_none());
        assert_eq!(select_all["commands"], json!(["selectAll"]));

        let arrow = key_down_params("ArrowLeft", "ArrowLeft", SHIFT, true);
        assert_eq!(arrow["type"], "rawKeyDown");
        assert_eq!(arrow["windowsVirtualKeyCode"], 37);
        assert_eq!(arrow["autoRepeat"], true);
    }

    #[test]
    fn punctuation_and_digits_have_virtual_key_codes() {
        assert_eq!(virtual_key_code("/", "Slash"), 191);
        assert_eq!(virtual_key_code("7", "Digit7"), 55);
        assert_eq!(virtual_key_code("é", ""), 0);
    }
}
