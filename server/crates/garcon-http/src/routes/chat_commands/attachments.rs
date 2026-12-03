//! Ports `server/legacy/server/controller/attachments/validation.ts`.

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
    use base64::{engine::Engine as _, prelude::BASE64_STANDARD};

    use super::*;

    fn attachment(name: &str, mime: &str, bytes: u64) -> AgentCommandImage {
        let base64 = "AAAA".repeat((bytes / 3) as usize);
        let padding = match bytes % 3 {
            1 => "AA==",
            2 => "AAA=",
            _ => "",
        };
        image(
            format!("data:{mime};base64,{base64}{padding}"),
            Some(name),
            None,
        )
    }

    fn image(data: String, name: Option<&str>, mime: Option<&str>) -> AgentCommandImage {
        AgentCommandImage {
            data,
            name: name.map(str::to_owned),
            mime_type: mime.map(str::to_owned),
        }
    }

    fn data_url(mime: &str, content: &[u8]) -> String {
        format!("data:{mime};base64,{}", BASE64_STANDARD.encode(content))
    }

    fn validated(images: Vec<AgentCommandImage>) -> Vec<AgentCommandImage> {
        let mut images = Some(images);
        validate_attachments(&mut images).unwrap();
        images.unwrap()
    }

    fn refusal(images: Vec<AgentCommandImage>) -> DomainError {
        validate_attachments(&mut Some(images)).unwrap_err()
    }

    #[test]
    fn accepts_common_browser_video_formats_and_canonicalizes_mime_aliases() {
        for (name, declared, mime) in [
            ("clip.mp4", "video/mp4", "video/mp4"),
            ("clip.mov", "video/quicktime", "video/quicktime"),
            ("clip.webm", "video/webm", "video/webm"),
            ("clip.mkv", "video/matroska", "video/x-matroska"),
            ("clip.m4v", "video/x-m4v", "video/mp4"),
        ] {
            let images = validated(vec![image(data_url(declared, b"video"), Some(name), None)]);
            assert_eq!(images[0].mime_type.as_deref(), Some(mime), "{name}");
        }
    }

    #[test]
    fn applies_the_25mb_video_cap_while_retaining_the_10mb_document_cap() {
        const MIB: u64 = 1024 * 1024;

        validate_attachments(&mut Some(vec![attachment(
            "clip.mp4",
            "video/mp4",
            MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES,
        )]))
        .unwrap();
        for (name, mime, max) in [
            ("huge.txt", "text/plain", MAX_CHAT_ATTACHMENT_FILE_BYTES),
            (
                "huge.mp4",
                "video/mp4",
                MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES,
            ),
        ] {
            let error = refusal(vec![attachment(name, mime, max + 1)]);
            assert_eq!(error.status, 413);
            assert_eq!(
                error.message,
                format!("File too large. Maximum file size is {}MB.", max / MIB)
            );
        }
        assert_eq!(
            MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES,
            MAX_CHAT_ATTACHMENT_TOTAL_BYTES
        );
    }

    #[test]
    fn enforces_command_attachment_count_and_combined_size() {
        const MIB: u64 = 1024 * 1024;

        let data = data_url("text/plain", b"x");
        let too_many = vec![image(data, None, None); 6];
        assert_eq!(refusal(too_many).message, "Maximum 5 files allowed");
        let error = refusal(vec![attachment("", "text/plain", 9 * MIB); 3]);
        assert_eq!(error.status, 413);
        assert_eq!(
            error.message,
            "Total upload too large. Maximum combined size is 25MB."
        );
    }

    #[test]
    fn normalizes_browser_data_urls_that_rely_on_a_declared_filename_derived_mime_type() {
        let data = format!("data:;base64,{}", BASE64_STANDARD.encode("# Notes"));
        let images = validated(vec![image(data, Some("notes.md"), Some("text/markdown"))]);

        assert_eq!(images[0].data, data_url("text/markdown", b"# Notes"));
        assert_eq!(images[0].name.as_deref(), Some("notes.md"));
        assert_eq!(images[0].mime_type.as_deref(), Some("text/markdown"));
    }

    #[test]
    fn normalizes_equivalent_video_mime_aliases_in_direct_send_payloads() {
        let images = validated(vec![image(
            data_url("video/x-m4v", b"video"),
            Some("clip.m4v"),
            Some("video/mp4"),
        )]);

        assert_eq!(images[0].data, data_url("video/mp4", b"video"));
        assert_eq!(images[0].name.as_deref(), Some("clip.m4v"));
        assert_eq!(images[0].mime_type.as_deref(), Some("video/mp4"));
    }

    #[test]
    fn admits_any_well_formed_file_type_and_canonicalizes_known_extensions() {
        const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

        let images = validated(vec![
            image(
                data_url("application/octet-stream", b"binary"),
                Some("payload.bin"),
                None,
            ),
            image(
                data_url("application/vnd.ms-excel", b"a,b"),
                Some("table.csv"),
                Some("application/vnd.ms-excel"),
            ),
            image(data_url("", b"sheet"), Some("budget.xlsx"), None),
        ]);

        let types: Vec<_> = images
            .iter()
            .map(|image| image.mime_type.clone().unwrap())
            .collect();
        assert_eq!(types, ["application/octet-stream", "text/csv", XLSX]);
    }

    #[test]
    fn rejects_empty_attachments_instead_of_dropping_them() {
        let data = "data:text/plain;base64,".to_owned();
        assert_eq!(
            refusal(vec![image(data, Some(".gitkeep"), None)]).message,
            "Attachment .gitkeep is empty."
        );
    }

    #[test]
    fn keeps_a_declared_image_type_that_disagrees_with_the_extension() {
        let images = validated(vec![image(
            data_url("image/png", b"png"),
            Some("shot.jpg"),
            Some("image/png"),
        )]);

        assert_eq!(images[0].mime_type.as_deref(), Some("image/png"));
    }

    #[test]
    fn rejects_malformed_attachment_mime_types() {
        let images = vec![image(
            data_url("not a mime", b"binary"),
            Some("payload"),
            None,
        )];
        assert_eq!(refusal(images).message, "Invalid attachment MIME type.");
    }

    #[test]
    fn rejects_mismatched_direct_send_mime_declarations() {
        let images = vec![image(
            data_url("text/plain", b"hello"),
            Some("hello"),
            Some("text/markdown"),
        )];
        assert_eq!(
            refusal(images).message,
            "Attachment MIME type does not match its data URL."
        );
    }

    #[test]
    fn rejects_direct_send_attachments_over_the_per_file_cap() {
        let images = vec![attachment(
            "huge.txt",
            "text/plain",
            MAX_CHAT_ATTACHMENT_FILE_BYTES + 1,
        )];
        assert_eq!(
            refusal(images).message,
            "File too large. Maximum file size is 10MB."
        );
    }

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
