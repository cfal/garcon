use std::fmt::Write;

fn escape(text: &str, preserve_body_whitespace: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if preserve_body_whitespace && matches!(character, '\n' | '\t') {
            escaped.push(character);
        } else if matches!(character,
            '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}' | '\u{061c}' |
            '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            let _ = write!(escaped, "\\u{:04x}", character as u32);
        } else {
            escaped.push(character);
        }
    }
    escaped
}

pub fn terminal_line(text: &str) -> String {
    escape(text, false)
}

pub fn terminal_body(text: &str) -> String {
    escape(text, true)
}
