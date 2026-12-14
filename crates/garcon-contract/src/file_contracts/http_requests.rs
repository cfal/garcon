use serde::{Deserialize, Deserializer, de::Error as _};

use super::{FileSaveConflictResolution, SaveTextRequest, is_file_revision_text};

#[derive(Deserialize)]
#[serde(from = "SaveTextBody")]
pub struct SaveTextHttpRequest(pub SaveTextRequest);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveTextBody {
    content: String,
    #[serde(deserialize_with = "revision")]
    expected_revision: String,
    conflict_resolution: FileSaveConflictResolution,
}

fn revision<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if !is_file_revision_text(&text) {
        return Err(D::Error::custom("expected a valid file revision"));
    }
    Ok(text)
}

impl From<SaveTextBody> for SaveTextHttpRequest {
    fn from(body: SaveTextBody) -> Self {
        Self(SaveTextRequest {
            content: body.content,
            expected_revision: body.expected_revision,
            conflict_resolution: body.conflict_resolution,
        })
    }
}
