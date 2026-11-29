//! Ports `server/controller/attachments/validation.ts`.

use std::sync::LazyLock;

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    attachments::{
        MAX_CHAT_ATTACHMENT_COUNT, MAX_CHAT_ATTACHMENT_FILE_BYTES, MAX_CHAT_ATTACHMENT_NAME_BYTES,
        MAX_CHAT_ATTACHMENT_TOTAL_BYTES, MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES,
        chat_attachment_mime_type, is_valid_attachment_mime_type, is_video_attachment_mime_type,
    },
    error_codes::ErrorCode,
    ws_requests::AgentCommandImage,
};
use garcon_js::trim;
use regex::Regex;

static DATA_URL: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: fixed attachment data URL pattern.
    Regex::new(r"^data:([^;,]*);base64,([A-Za-z0-9+/]*={0,2})\z").expect("data URL pattern")
});

pub(super) fn validate_attachments(
    images: &mut Option<Vec<AgentCommandImage>>,
) -> Result<(), DomainError> {
    let Some(images) = images else { return Ok(()) };
    if images.len() as u64 > MAX_CHAT_ATTACHMENT_COUNT {
        return Err(DomainError::new_validation("Maximum 5 files allowed"));
    }
    let invalid = || DomainError::new_validation("Invalid attachment payload.");
    let too_large =
        |message: String| DomainError::new(ErrorCode::VALIDATION_FAILED, message, 413, false);
    let mut total = 0;
    for (index, image) in images.iter_mut().enumerate() {
        let parts = DATA_URL.captures(&image.data).ok_or_else(invalid)?;
        let name = image
            .name
            .take()
            .filter(|name| !trim(name).is_empty())
            .unwrap_or_else(|| format!("attachment-{}", index + 1));
        if name.len() as u64 > MAX_CHAT_ATTACHMENT_NAME_BYTES {
            return Err(DomainError::new_validation("Attachment name is too long."));
        }
        let normalized = |raw: &str| {
            let raw = trim(raw).to_lowercase();
            (!raw.is_empty()).then(|| chat_attachment_mime_type(&name, Some(&raw)))
        };
        let data_type = normalized(&parts[1]);
        let declared = image.mime_type.as_deref().and_then(normalized);
        if data_type
            .as_ref()
            .zip(declared.as_ref())
            .is_some_and(|(data, declared)| data != declared)
        {
            return Err(DomainError::new_validation(
                "Attachment MIME type does not match its data URL.",
            ));
        }
        let mime = data_type
            .or(declared)
            .unwrap_or_else(|| chat_attachment_mime_type(&name, None));
        if !is_valid_attachment_mime_type(&mime) {
            return Err(DomainError::new_validation("Invalid attachment MIME type."));
        }
        let base64 = &parts[2];
        let padding = base64.len() - base64.trim_end_matches('=').len();
        if (padding > 0 && base64.len() % 4 != 0) || base64.len() % 4 == 1 {
            return Err(invalid());
        }
        let size = (base64.len() as u64) * 3 / 4 - padding as u64;
        if size == 0 {
            return Err(DomainError::new_validation(format!(
                "Attachment {name} is empty."
            )));
        }
        let max = if is_video_attachment_mime_type(&mime) {
            MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES
        } else {
            MAX_CHAT_ATTACHMENT_FILE_BYTES
        };
        if size > max {
            return Err(too_large(format!(
                "File too large. Maximum file size is {}MB.",
                max / (1024 * 1024)
            )));
        }
        total += size;
        if total > MAX_CHAT_ATTACHMENT_TOTAL_BYTES {
            return Err(too_large(
                "Total upload too large. Maximum combined size is 25MB.".into(),
            ));
        }
        image.data = format!("data:{mime};base64,{base64}");
        image.name = Some(name);
        image.mime_type = Some(mime);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_data_and_declared_type_without_rewriting_base64() {
        let mut images = Some(vec![
            AgentCommandImage {
                data: "data:;base64,QQ==".into(),
                name: None,
                mime_type: Some(" IMAGE/PNG ".into()),
            },
            AgentCommandImage {
                data: "data:;base64,QQ".into(),
                name: Some("example.pdf".into()),
                mime_type: None,
            },
        ]);
        validate_attachments(&mut images).unwrap();
        let images = images.unwrap();
        assert_eq!(images[0].data, "data:image/png;base64,QQ==");
        assert_eq!(images[0].name.as_deref(), Some("attachment-1"));
        assert_eq!(images[1].data, "data:application/pdf;base64,QQ");
    }

    #[test]
    fn rejects_padding_empty_payload_and_conflicting_types() {
        for (data, mime, message) in [
            ("data:;base64,QQ=", None, "Invalid attachment payload."),
            ("data:;base64,", None, "Attachment attachment-1 is empty."),
            (
                "data:image/gif;base64,QQ==",
                Some("image/png"),
                "Attachment MIME type does not match its data URL.",
            ),
        ] {
            let mut images = Some(vec![AgentCommandImage {
                data: data.into(),
                name: None,
                mime_type: mime.map(str::to_owned),
            }]);
            assert_eq!(
                validate_attachments(&mut images).unwrap_err().message,
                message
            );
        }
    }
}
