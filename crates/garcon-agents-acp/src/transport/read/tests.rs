use super::*;

#[test]
fn decodes_byte_streams_as_textdecoder_does() {
    let fixture = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/acp-textdecoder.json"
    ))
    .unwrap();
    let cases: Value = garcon_js::json::from_str(&fixture).unwrap();
    let cases = cases.as_array().unwrap();
    assert!(cases.len() > 100, "{} cases", cases.len());
    for case in cases {
        let chunks = case["chunks"].as_array().unwrap();
        let mut buffer = LineBuffer::new();
        let mut lines = Vec::new();
        for chunk in chunks {
            let bytes: Vec<u8> = chunk
                .as_array()
                .unwrap()
                .iter()
                .map(|byte| byte.as_u64().unwrap() as u8)
                .collect();
            buffer
                .receive(Some(&bytes), MAX_OUTPUT_LINE_BYTES, &mut lines)
                .unwrap();
        }
        buffer
            .receive(None, MAX_OUTPUT_LINE_BYTES, &mut lines)
            .unwrap();
        let lines: Vec<_> = lines
            .iter()
            .map(|line| trim(&decode_line(line, false).unwrap()).to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        let expected: Vec<_> = case["text"]
            .as_str()
            .unwrap()
            .split('\n')
            .map(trim)
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(lines, expected, "{case}");
    }
}
