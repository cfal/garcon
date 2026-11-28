use std::{io, ops::Range, path::Path};

use garcon_contract::share_types::{SharedChatOrigin, SharedChatSnapshot};
use garcon_js::{is_safe_integer, json};
use serde::Serialize;
use serde_json::Value;
use tokio::{fs::File, io::AsyncReadExt};

pub const SHARE_ARTIFACT_REVISION: u64 = 2;
pub(crate) const HEADER_READ_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareIndexEntry {
    pub share_token: String,
    pub chat_id: String,
    pub title: String,
    pub agent_id: String,
    pub model: String,
    pub project_path: String,
    pub shared_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareSnapshotHeader {
    #[serde(flatten)]
    pub entry: ShareIndexEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<SharedChatOrigin>,
    pub message_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frozen_message_count: Option<u64>,
}

pub fn is_valid_share_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub fn normalize_share_index_entry(token: &str, data: &Value) -> Option<ShareIndexEntry> {
    let data = data.as_object()?;
    let token = data
        .get("shareToken")
        .and_then(Value::as_str)
        .unwrap_or(token);
    let field = |key| {
        data.get(key)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    is_valid_share_token(token).then_some(())?;
    Some(ShareIndexEntry {
        share_token: token.into(),
        chat_id: field("chatId")?,
        title: field("title")?,
        agent_id: field("agentId")?,
        model: field("model")?,
        project_path: field("projectPath")?,
        shared_at: field("sharedAt")?,
    })
}

pub(super) fn count(data: &Value) -> Option<u64> {
    json::as_number(data)
        .filter(|&n| n >= 0.0 && is_safe_integer(n))
        .map(|n| n as u64)
}

fn origin(data: &Value) -> Option<SharedChatOrigin> {
    let view = data["transcriptViewId"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    Some(SharedChatOrigin {
        transcript_view_id: view.into(),
        last_ordinal: count(&data["lastOrdinal"])?,
    })
}

pub fn decode_share_snapshot_header(token: &str, line: &str) -> Option<ShareSnapshotHeader> {
    let data = json::parse(line).ok()?;
    let entry = normalize_share_index_entry(token, &data)?;
    let message_count = count(&data["messageCount"])?;
    let frozen_message_count = match data.get("frozenMessageCount") {
        Some(data) => Some(count(data).filter(|&n| n > 0 && n < message_count)?),
        None => None,
    };
    Some(ShareSnapshotHeader {
        entry,
        origin: origin(&data["origin"]),
        message_count,
        frozen_message_count,
    })
}

pub fn decode_legacy_share_snapshot(token: &str, data: &Value) -> Option<SharedChatSnapshot> {
    let entry = normalize_share_index_entry(token, data)?;
    Some(SharedChatSnapshot {
        share_token: entry.share_token,
        chat_id: entry.chat_id,
        title: entry.title,
        agent_id: entry.agent_id,
        model: entry.model,
        project_path: entry.project_path,
        shared_at: entry.shared_at,
        origin: origin(&data["origin"]),
        frozen_message_count: None,
        messages: data["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .map(Into::into)
            .collect(),
    })
}

pub struct SharedChatMessages {
    pub header: ShareSnapshotHeader,
    pub messages: Vec<String>,
}

pub fn decode_share_snapshot(token: &str, text: &str) -> Option<SharedChatMessages> {
    let mut lines = text.split('\n');
    let header = decode_share_snapshot_header(token, lines.next()?)?;
    let messages = lines.map(str::to_owned).collect::<Vec<_>>();
    (messages.len() as u64 == header.message_count)
        .then_some(SharedChatMessages { header, messages })
}

pub fn encode_share_snapshot(
    header: &ShareSnapshotHeader,
    messages: &[Value],
) -> Result<Vec<u8>, serde_json::Error> {
    encode_lines(header, messages)
}

/// Publication appends the token to the request metadata; normalized older
/// snapshots start with the token instead.
pub fn encode_published_share_snapshot(
    header: &ShareSnapshotHeader,
    messages: &[Value],
) -> Result<Vec<u8>, serde_json::Error> {
    let mut value = serde_json::to_value(header)?;
    // INFALLIBLE: ShareSnapshotHeader always serializes as an object.
    let object = value
        .as_object_mut()
        .expect("the snapshot header is an object");
    if let Some((key, token)) = object.shift_remove_entry("shareToken") {
        // INFALLIBLE: ShareSnapshotHeader never skips messageCount.
        let position = object
            .keys()
            .position(|key| key == "messageCount")
            .expect("snapshot header has a count");
        object.shift_insert(position, key, token);
    }
    encode_lines(&value, messages)
}

fn encode_lines(header: &impl Serialize, messages: &[Value]) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(header)?;
    for message in messages {
        bytes.push(b'\n');
        bytes.extend(json::stringify(message).as_bytes());
    }
    Ok(bytes)
}

/// Reads a header and selected lines from one open handle, counting skipped lines
/// without retaining them. Async reads bound the amount scanned on each turn.
pub async fn read_share_snapshot_range(
    path: &Path,
    token: &str,
    select: impl FnOnce(&ShareSnapshotHeader) -> Range<u64>,
) -> io::Result<Option<SharedChatMessages>> {
    let mut file = File::open(path).await?;
    let mut buffer = vec![0_u8; HEADER_READ_BYTES];
    let mut partial = Vec::new();
    let mut selected = Vec::new();
    let mut header = None;
    let mut select = Some(select);
    let mut range = 0..0;
    let mut ordinal = 0;
    let mut finish = |part: &mut Vec<u8>, range: &mut Range<u64>| {
        if header.is_none() {
            let value = decode_share_snapshot_header(token, &String::from_utf8_lossy(part))?;
            // INFALLIBLE: selection is consumed only when the header is set.
            *range = select.take().expect("selection is made once")(&value);
            header = Some(value);
        } else {
            if range.contains(&ordinal) {
                selected.push(String::from_utf8_lossy(part).into_owned());
            }
            ordinal += 1;
        }
        part.clear();
        Some(())
    };
    let mut first_line = true;
    let mut line_index = 0;
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        for (index, chunk) in buffer[..read].split(|&b| b == b'\n').enumerate() {
            if index > 0 {
                if finish(&mut partial, &mut range).is_none() {
                    return Ok(None);
                }
                if first_line {
                    first_line = false;
                } else {
                    line_index += 1;
                }
            }
            // The range is selected when the header finishes. Keeping only
            // selected bytes avoids allocating a skipped oversized line.
            if first_line || range.contains(&line_index) {
                partial.extend_from_slice(chunk);
            }
        }
    }
    if finish(&mut partial, &mut range).is_none() {
        return Ok(None);
    }
    Ok(header
        .filter(|h| h.message_count == ordinal)
        .map(|header| SharedChatMessages {
            header,
            messages: selected,
        }))
}
