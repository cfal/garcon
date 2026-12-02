use std::borrow::Cow;

const OMITTED: &str = "[data URL omitted from export]";
const SCHEME: &[u8] = b"data:";

pub fn redact_data_url(value: &str) -> Cow<'_, str> {
    let bytes = value.as_bytes();
    let starts = bytes
        .windows(SCHEME.len())
        .enumerate()
        .filter(|(_, tag)| tag.eq_ignore_ascii_case(SCHEME))
        .map(|(i, _)| i);
    let mut starts = starts.peekable();
    if starts.peek().is_none() {
        return Cow::Borrowed(value);
    }
    let trimmed = garcon_js::trim(value);
    if trimmed
        .as_bytes()
        .get(..SCHEME.len())
        .is_some_and(|tag| tag.eq_ignore_ascii_case(SCHEME))
        && header_end(trimmed.as_bytes(), 0).is_some()
        && !trimmed.chars().any(js_space)
    {
        let start = value.len() - garcon_js::trim_start(value).len();
        return Cow::Owned(format!(
            "{}{OMITTED}{}",
            &value[..start],
            &value[start + trimmed.len()..]
        ));
    }

    let mut token_end = 0;
    let mut copied = 0;
    let mut open_parens = 0;
    let mut output = String::new();
    for start in starts {
        if start < copied || blocked_scheme(bytes, start) {
            continue;
        }
        let Some(payload) = header_end(bytes, start) else {
            continue;
        };
        if start >= token_end {
            token_end = (payload..bytes.len())
                .find(|&i| {
                    matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n')
                        && byte_before(bytes, i) != Some(b'\\')
                })
                .unwrap_or(bytes.len());
        }
        let link_end = markdown_destination_end(value, start, token_end);
        let end = link_end.unwrap_or_else(|| {
            let quoted = byte_before(bytes, start) == Some(b'\'');
            value[payload..]
                .find(|c| js_space(c) || matches!(c, '"' | '<' | '>') || (quoted && c == '\''))
                .map_or(bytes.len(), |i| payload + i)
        });

        for &byte in &bytes[copied..start] {
            match byte {
                b'(' => open_parens += 1,
                b')' => open_parens = usize::saturating_sub(open_parens, 1),
                _ => (),
            }
        }
        output.push_str(&value[copied..start]);
        output.push_str(OMITTED);
        copied = end;
        if link_end.is_some() || open_parens == 0 {
            continue;
        }
        let mut punctuation = end;
        while punctuation > start
            && matches!(
                byte_before(bytes, punctuation),
                Some(b'.' | b',' | b';' | b':' | b'!' | b'?')
            )
        {
            punctuation -= 1;
        }
        let mut closing = punctuation;
        while open_parens != 0 && byte_before(bytes, closing) == Some(b')') {
            closing -= 1;
            open_parens -= 1;
        }
        if closing < punctuation {
            output.push_str(&value[closing..end]);
        }
    }
    if copied == 0 {
        return Cow::Borrowed(value);
    }
    output.push_str(&value[copied..]);
    Cow::Owned(output)
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn blocked_scheme(bytes: &[u8], start: usize) -> bool {
    byte_before(bytes, start).is_some_and(word)
        || (matches!(byte_before(bytes, start), Some(b'.' | b'+' | b'-'))
            && start >= 2
            && word(bytes[start - 2]))
}

fn mime_token_end(bytes: &[u8], start: usize) -> usize {
    (start..bytes.len())
        .find(|&i| !word(bytes[i]) && !b"!#$%&'*+.^`|~-".contains(&bytes[i]))
        .unwrap_or(bytes.len())
}

fn header_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + SCHEME.len();
    let first = mime_token_end(bytes, i);
    if first > i && bytes.get(first) == Some(&b'/') {
        i = mime_token_end(bytes, first + 1);
        if i == first + 1 {
            return None;
        }
    }
    while bytes.get(i) == Some(&b';') {
        let end = mime_token_end(bytes, i + 1);
        if end == i + 1 {
            return None;
        }
        i = end;
        if bytes.get(i) == Some(&b'=') {
            let end = mime_token_end(bytes, i + 1);
            if end == i + 1 {
                return None;
            }
            i = end;
        }
    }
    (bytes.get(i) == Some(&b',')).then_some(i + 1)
}

fn js_space(character: char) -> bool {
    garcon_js::trim(character.encode_utf8(&mut [0; 4])).is_empty()
}

fn byte_before(bytes: &[u8], i: usize) -> Option<u8> {
    i.checked_sub(1).map(|i| bytes[i])
}

fn escaped(bytes: &[u8], i: usize) -> bool {
    bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 1
}

fn markdown_destination_end(value: &str, start: usize, token_end: usize) -> Option<usize> {
    let bytes = value.as_bytes();
    if byte_before(bytes, start) == Some(b'<') {
        if escaped(bytes, start - 1) {
            return None;
        }
        return link_destination_end(value, start - 1, bytes.len()).map(|i| i - 1);
    }
    let prefix = value[..start].trim_end_matches(js_space).as_bytes();
    let opening = prefix.len();
    if !matches!(prefix, [.., b']', b':' | b'(']) || escaped(bytes, opening - 2) {
        return None;
    }
    if prefix[opening - 1] == b':' {
        return Some(token_end);
    }
    let Some(end) = link_destination_end(value, start, token_end) else {
        return Some(token_end);
    };

    // A glued suffix before a second close may be payload, not prose.
    let suffix = value.get(end..)?.strip_prefix(')');
    if let Some(suffix) = suffix {
        let boundary = suffix.find(|c| js_space(c) || "()[]<>\"'".contains(c));
        if let Some(boundary) = boundary.filter(|&i| i > 0 && suffix.as_bytes()[i] == b')') {
            return Some(end + 1 + boundary);
        }
    }
    Some(end)
}

// Only the end position of markdown-it's parseLinkDestination is used; entity
// decoding and punctuation unescaping do not affect the redaction boundary.
fn link_destination_end(value: &str, start: usize, max: usize) -> Option<usize> {
    let bytes = value.as_bytes();
    let angled = bytes[start] == b'<';
    let mut i = start + usize::from(angled);
    let mut level = 0;
    while i < max {
        match bytes[i] {
            b'\\' if i + 1 < max => {
                if !angled && bytes[i + 1] == b' ' {
                    i += 1;
                    break;
                }
                i += 2;
                continue;
            }
            b'\n' | b'<' if angled => return None,
            b'>' if angled => return Some(i + 1),
            0..=b' ' | 0x7f if !angled => break,
            b'(' if !angled => {
                level += 1;
                if level > 32 {
                    return None;
                }
            }
            b')' if !angled => {
                if level == 0 {
                    break;
                }
                level -= 1;
            }
            _ => (),
        }
        i += 1;
    }
    (!angled && i > start && level == 0).then_some(i)
}
