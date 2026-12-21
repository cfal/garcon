use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_contract::{error_codes::ErrorCode, file_contracts::MAX_FILE_VIEW_BYTES};
use garcon_interface::domain_error::DomainError;
use garcon_js::utf16;
use serde_json::Value;

pub fn decode_file_data(value: &Value) -> Result<Vec<u8>, DomainError> {
    decode_bounded_file_data(value, MAX_FILE_VIEW_BYTES)
}

pub fn decode_bounded_file_data(value: &Value, max_bytes: usize) -> Result<Vec<u8>, DomainError> {
    let limit = max_bytes.min(MAX_FILE_VIEW_BYTES);
    let value = value.as_str().ok_or_else(invalid_file_data)?;
    if utf16::len(value) > 4 * limit.div_ceil(3) {
        return Err(file_too_large(limit));
    }
    let Ok(bytes) = STANDARD.decode(value) else {
        let digits = value
            .bytes()
            .take_while(|&byte| byte != b'=')
            .filter(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_')
            })
            .count();
        return Err(if digits * 6 / 8 > limit {
            file_too_large(limit)
        } else {
            invalid_file_data()
        });
    };
    if bytes.len() > limit {
        return Err(file_too_large(limit));
    }
    Ok(bytes)
}

pub fn decode_file_text(value: &Value) -> Result<String, DomainError> {
    String::from_utf8(decode_file_data(value)?).map_err(|_| invalid_file_data())
}

pub fn invalid_file_data() -> DomainError {
    DomainError::new(
        ErrorCode::FILE_INVALID_DATA,
        "Invalid file request or response",
        400,
        false,
    )
}

fn file_too_large(limit: usize) -> DomainError {
    DomainError::new(
        ErrorCode::FILE_TOO_LARGE,
        if limit == MAX_FILE_VIEW_BYTES {
            "File exceeds the 4 MiB limit".to_owned()
        } else {
            format!("File exceeds the {limit} byte read limit")
        },
        413,
        false,
    )
}

pub fn validate_file_rpc_request(method: &str, request: &Value) -> Result<(), DomainError> {
    let request = request.as_object().ok_or_else(invalid_file_data)?;
    let valid_path = |value: Option<&Value>| {
        value.and_then(Value::as_str).is_some_and(|value| {
            !value.is_empty() && utf16::len(value) <= 4096 && !value.contains('\0')
        })
    };
    let valid = match method {
        "files.tree" | "files.browse" => {
            !request.contains_key("directoryPath") || valid_path(request.get("directoryPath"))
        }
        "files.createDirectory" => {
            valid_path(request.get("parentPath"))
                && request
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| utf16::len(name) <= 4096)
        }
        _ => {
            valid_path(request.get("projectPath"))
                && (method == "files.list" || valid_path(request.get("filePath")))
                && (method != "files.read"
                    || request.get("maxBytes").is_none_or(|limit| {
                        limit
                            .as_f64()
                            .and_then(garcon_interface::files::file_read_byte_limit)
                            .is_some()
                    }))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(invalid_file_data())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PIECES: [&str; 15] = [
        "A", "Q", "g", "w", "E", "B", "f", "+", "/", "=", "-", "_", " ", "\n", "\u{e9}",
    ];

    #[test]
    fn read_limits_can_only_narrow_the_file_service_cap() {
        let read = |n| {
            validate_file_rpc_request(
                "files.read",
                &json!({
                    "projectPath": "/example", "filePath": "example.txt", "maxBytes": n
                }),
            )
        };
        for cap in [json!(0), json!(1), json!(2.0), json!(MAX_FILE_VIEW_BYTES)] {
            assert!(read(cap).is_ok());
        }
        for cap in [
            json!(-1),
            json!(0.1),
            json!("1"),
            json!(MAX_FILE_VIEW_BYTES + 1),
            Value::Null,
        ] {
            assert!(read(cap).is_err());
        }
    }

    fn matches_reencode_check(input: &str) -> bool {
        let reencoded = STANDARD
            .decode(input)
            .ok()
            .filter(|bytes| STANDARD.encode(bytes) == input);
        match decode_file_data(&json!(input)) {
            Ok(bytes) => {
                assert_eq!(Some(bytes), reencoded, "{input:?}");
                true
            }
            Err(error) => {
                assert_eq!(error.code, ErrorCode::FILE_INVALID_DATA, "{input:?}");
                assert_eq!(reencoded, None, "{input:?}");
                false
            }
        }
    }

    #[test]
    fn accepts_only_canonical_padding_and_trailing_bits() {
        let cases: [(&str, Option<&[u8]>); 21] = [
            ("", Some(b"")),
            ("/w==", Some(&[0xff])),
            ("//8=", Some(&[0xff, 0xff])),
            ("////", Some(&[0xff, 0xff, 0xff])),
            ("aGVsbG8=", Some(b"hello")),
            ("/x==", None),
            ("//9=", None),
            ("/w", None),
            ("//8", None),
            ("/w=", None),
            ("/w===", None),
            ("//8==", None),
            ("////=", None),
            ("////====", None),
            ("/w==////", None),
            (" /w==", None),
            ("/w==\n", None),
            ("//\n8=", None),
            ("_w==", None),
            ("-_8=", None),
            ("\u{e9}w==", None),
        ];
        for (input, expected) in cases {
            assert_eq!(
                matches_reencode_check(input),
                expected.is_some(),
                "{input:?}"
            );
            if let Some(expected) = expected {
                assert_eq!(decode_file_data(&json!(input)).unwrap(), expected);
            }
        }
    }

    #[test]
    fn accepts_exactly_the_inputs_that_reencode_to_themselves() {
        let mut suffixes = vec![String::new()];
        let mut shorter = vec![String::new()];
        for _ in 0..4 {
            shorter = shorter
                .iter()
                .flat_map(|prefix| PIECES.iter().map(move |piece| format!("{prefix}{piece}")))
                .collect();
            suffixes.extend(shorter.iter().cloned());
        }
        let mut accepted = 0;
        let mut total = 0;
        for prefix in ["", "AAAA", &"QUJD".repeat(8)] {
            for suffix in &suffixes {
                total += 1;
                accepted += usize::from(matches_reencode_check(&format!("{prefix}{suffix}")));
            }
        }
        assert!(accepted > 0 && accepted < total);

        let canonical = STANDARD.encode(
            (0..40_u8)
                .map(|byte| byte.wrapping_mul(37))
                .collect::<Vec<_>>(),
        );
        assert!(matches_reencode_check(&canonical));
        for index in 0..=canonical.len() {
            for piece in PIECES {
                matches_reencode_check(&format!(
                    "{}{piece}{}",
                    &canonical[..index],
                    &canonical[index..]
                ));
                if index < canonical.len() {
                    matches_reencode_check(&format!(
                        "{}{piece}{}",
                        &canonical[..index],
                        &canonical[index + 1..]
                    ));
                }
            }
        }
    }

    #[test]
    fn reports_oversized_payloads_as_too_large_even_when_noncanonical() {
        let code = |input: &str| decode_file_data(&json!(input)).map_err(|error| error.code);
        let replace_last_quantum =
            |encoded: &str, quantum: &str| format!("{}{quantum}", &encoded[..encoded.len() - 4]);

        let at_limit = STANDARD.encode(vec![0xa5; MAX_FILE_VIEW_BYTES]);
        assert!(at_limit.ends_with("=="));
        assert_eq!(
            code(&at_limit).map(|bytes| bytes.len()),
            Ok(MAX_FILE_VIEW_BYTES)
        );
        assert_eq!(
            code(&replace_last_quantum(&at_limit, "pR==")),
            Err(ErrorCode::FILE_INVALID_DATA)
        );

        let over_limit = STANDARD.encode(vec![0xa5; MAX_FILE_VIEW_BYTES + 1]);
        assert_eq!(over_limit.len(), at_limit.len());
        assert!(over_limit.ends_with('='));
        assert_eq!(code(&over_limit), Err(ErrorCode::FILE_TOO_LARGE));
        assert_eq!(
            code(&replace_last_quantum(&over_limit, "paV=")),
            Err(ErrorCode::FILE_TOO_LARGE)
        );
        assert_eq!(
            code(&format!("{over_limit}AAAA")),
            Err(ErrorCode::FILE_TOO_LARGE)
        );
    }
}
