use garcon_base::task_worker::TaskFailure;
use garcon_contract::{
    chat_export_contracts::TranscriptExportResponse,
    chat_handoff_artifact_contracts::ChatHandoffArtifactResponse,
    chat_id::ChatId,
    script::{SCRIPT_DOCUMENT_PAGE_BYTES, ScriptExportChatResult, script_document_cursor},
};
use garcon_interface::domain_error::DomainError;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) struct Document {
    chat_id: ChatId,
    transcript_view_id: String,
    last_ordinal: u64,
    document: String,
}

impl From<TranscriptExportResponse> for Document {
    fn from(response: TranscriptExportResponse) -> Self {
        Self {
            chat_id: response.chat_id,
            transcript_view_id: response.transcript_view_id,
            last_ordinal: response.last_ordinal,
            document: response.document,
        }
    }
}

impl From<ChatHandoffArtifactResponse> for Document {
    fn from(response: ChatHandoffArtifactResponse) -> Self {
        Self {
            chat_id: response.chat_id,
            transcript_view_id: response.transcript_view_id,
            last_ordinal: response.last_ordinal,
            document: response.document,
        }
    }
}

#[derive(Clone)]
pub struct DocumentPageRequest {
    pub chat_id: ChatId,
    pub view_id: String,
    pub binding: [u8; 32],
    pub cursor: Option<String>,
    pub limit_bytes: u32,
}

impl DocumentPageRequest {
    pub(crate) fn through(&self) -> Result<Option<(&str, u64)>, DomainError> {
        self.cursor
            .as_deref()
            .map(|value| {
                let (_, ordinal) = script_document_cursor(value).ok_or_else(stale_document)?;
                Ok((self.view_id.as_str(), ordinal))
            })
            .transpose()
    }

    pub(crate) fn extract(
        &self,
        document: Document,
        stop: &CancellationToken,
    ) -> Result<Option<ScriptExportChatResult>, TaskFailure> {
        if self.chat_id != document.chat_id
            || self.view_id != document.transcript_view_id
            || !(4..=SCRIPT_DOCUMENT_PAGE_BYTES).contains(&self.limit_bytes)
        {
            return Ok(None);
        }
        let text = document.document;
        let mut hash = Sha256::new();
        hash.update(self.binding);
        hash.update(document.last_ordinal.to_be_bytes());
        for chunk in text.as_bytes().chunks(65536) {
            if stop.is_cancelled() {
                return Err(TaskFailure::new("Projection cancelled"));
            }
            hash.update(chunk);
        }
        let cursor_for = |offset: usize| {
            let signature = hash
                .clone()
                .chain_update((offset as u64).to_be_bytes())
                .finalize();
            format!("{offset:016x}{:016x}{signature:x}", document.last_ordinal)
        };
        let start = if let Some(cursor) = &self.cursor {
            let Some((offset, ordinal)) = script_document_cursor(cursor) else {
                return Ok(None);
            };
            if ordinal != document.last_ordinal
                || offset >= text.len()
                || !text.is_char_boundary(offset)
                || cursor_for(offset) != *cursor
            {
                return Ok(None);
            }
            offset
        } else {
            0
        };
        let end = text.floor_char_boundary((start + self.limit_bytes as usize).min(text.len()));
        Ok(Some(ScriptExportChatResult {
            chat_id: document.chat_id,
            document: text[start..end].to_owned(),
            total_bytes: text.len() as u64,
            next_cursor: (end < text.len()).then(|| cursor_for(end)),
        }))
    }
}

pub(crate) fn stale_document() -> DomainError {
    DomainError::new(
        garcon_contract::error_codes::ErrorCode::STALE_TRANSCRIPT_VIEW,
        "Transcript projection changed",
        409,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_reconstruct_unicode_and_reject_stale_continuations() {
        let mut request = DocumentPageRequest {
            chat_id: ChatId::parse_str("1785337200123456").unwrap(),
            view_id: "view".into(),
            binding: [1; 32],
            cursor: None,
            limit_bytes: 4,
        };
        let render = |text: &str, ordinal: u64| Document {
            chat_id: ChatId::parse_str("1785337200123456").unwrap(),
            transcript_view_id: "view".into(),
            last_ordinal: ordinal,
            document: text.into(),
        };
        let stop = CancellationToken::new();
        let text = "abc𐐀z";
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(request.extract(render(text, 1), &cancelled).is_err());
        let first = request.extract(render(text, 1), &stop).unwrap().unwrap();
        assert_eq!(first.document, "abc");
        request.cursor = first.next_cursor;
        assert!(
            request
                .extract(render("abc𐐀y", 1), &stop)
                .unwrap()
                .is_none()
        );
        assert!(request.extract(render(text, 2), &stop).unwrap().is_none());
        request.binding = [2; 32];
        assert!(request.extract(render(text, 1), &stop).unwrap().is_none());
        request.binding = [1; 32];
        let cursor = request.cursor.clone();
        request
            .cursor
            .as_mut()
            .unwrap()
            .replace_range(..16, "0000000000000001");
        assert!(request.extract(render(text, 1), &stop).unwrap().is_none());
        request.cursor = cursor;
        let second = request.extract(render(text, 1), &stop).unwrap().unwrap();
        request.cursor = second.next_cursor;
        let last = request.extract(render(text, 1), &stop).unwrap().unwrap();
        assert_eq!(first.document + &second.document + &last.document, text);
        assert!(last.next_cursor.is_none());
        request.view_id = "replacement".into();
        assert!(request.extract(render(text, 1), &stop).unwrap().is_none());
    }
}

#[cfg(test)]
mod growth;
