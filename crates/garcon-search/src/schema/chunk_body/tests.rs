use rusqlite::types::ValueRef;
use zstd::zstd_safe::get_frame_content_size;

use super::*;

fn encode(body: &str) -> Vec<u8> {
    ChunkBodyEncoder::default().encode(body).unwrap()
}

fn decode(blob: &[u8]) -> Result<String, ChunkBodyError> {
    ChunkBodyDecoder::default().decode(blob)
}

#[test]
fn one_encoder_and_decoder_round_trip_every_body_in_a_batch() {
    let bodies = [
        "Synthetic #731.\u{85}then\u{feff}more \u{1f469}\u{200d}\u{1f4bb}",
        "abc-123 checked\u{a0}CAF\u{c9} caf\u{e9} \u{4e2d}\u{6587}",
        "line\n\ttab\r\nnul\u{0}end",
        &"synthetic tool output line with repeated context\n".repeat(2_000),
    ];
    let mut encoder = ChunkBodyEncoder::default();
    let mut decoder = ChunkBodyDecoder::default();
    assert!(encoder.0.is_none() && decoder.0.is_none());
    for body in bodies {
        let blob = encoder.encode(body).unwrap();
        assert_eq!(
            get_frame_content_size(&blob).unwrap(),
            Some(body.len() as u64)
        );
        assert_eq!(decoder.decode(&blob).unwrap(), body);
        assert_eq!(decoder.decode_value(ValueRef::Blob(&blob)).unwrap(), body);
    }
    assert!(encoder.0.is_some() && decoder.0.is_some());
    let repetitive = encoder.encode(bodies[3]).unwrap();
    assert!(repetitive.len() * 20 < bodies[3].len());
}

#[test]
fn a_damaged_or_truncated_frame_is_a_typed_error() {
    let blob = encode("synthetic checksum protected body");
    let mut damaged = blob.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x01;
    let mut flipped = blob.clone();
    flipped[blob.len() / 2] ^= 0x40;
    let frames: [&[u8]; 6] = [
        &damaged,
        &flipped,
        &blob[..blob.len() - 1],
        &blob[4..],
        b"not a zstd frame",
        &[],
    ];
    let mut decoder = ChunkBodyDecoder::default();
    for corrupt in frames {
        let error = decoder.decode(corrupt).unwrap_err();
        assert!(matches!(error, ChunkBodyError::Invalid(_)));
        assert_eq!(error.to_string(), CHUNK_BODY_INVALID);
    }
    assert_eq!(
        decoder.decode(&blob).unwrap(),
        "synthetic checksum protected body"
    );
}

#[test]
fn decoding_is_bounded_by_the_ingest_row_limit_with_or_without_a_declared_size() {
    let largest = "x".repeat(SEARCH_INGEST_ROW_MAX_BYTES);
    assert_eq!(decode(&encode(&largest)).unwrap().len(), largest.len());
    let oversized = "x".repeat(SEARCH_INGEST_ROW_MAX_BYTES + 1);
    assert!(decode(&encode(&oversized)).is_err());
    let undeclared = zstd::stream::encode_all(oversized.as_bytes(), 3).unwrap();
    assert_eq!(get_frame_content_size(&undeclared).unwrap(), None);
    assert!(decode(&undeclared).is_err());
}

#[test]
fn rejects_non_utf8_empty_and_non_blob_bodies() {
    let invalid_utf8 = zstd::bulk::compress(&[0x66, 0xff, 0xfe, 0x66], 3).unwrap();
    assert!(decode(&invalid_utf8).is_err());
    assert!(decode(&encode("")).is_err());
    let mut decoder = ChunkBodyDecoder::default();
    for value in [
        ValueRef::Null,
        ValueRef::Integer(1),
        ValueRef::Real(1.0),
        ValueRef::Text(b"plain text"),
    ] {
        assert!(decoder.decode_value(value).is_err());
    }
}
